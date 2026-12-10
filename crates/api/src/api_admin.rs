use crate::{delete_file, save_avatar, save_file_overwrite, CommonMessage};
use actix_multipart::form::tempfile::TempFile;
use actix_multipart::form::text::Text;
use actix_multipart::form::MultipartForm;
use actix_web::{get, post, web, Responder};
use my_config::{Config, ConfigData, LlmServer};
use my_db::db_ads::{self, Ads, AdsCond};
use my_db::db_character::{self, Bio, Character};
use my_db::db_relation::{self, Relation, RelationCond};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use std::path::{Path, PathBuf};
use tokio::fs;
use tracing::error;
use web_misc::db::DBPool;

pub fn scope(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/admin")
            .service(
                web::scope("/user")
                    .service(user_search)
                    .service(user_get)
                    .service(user_delete)
                    .service(user_update),
            )
            .service(
                web::scope("/sponsored")
                    .service(sponsored_search)
                    .service(sponsored_get)
                    .service(sponsored_delete)
                    .service(sponsored_update),
            )
            .service(
                web::scope("/relation")
                    .service(relation_search)
                    .service(relation_get)
                    .service(relation_delete)
                    .service(relation_update),
            )
            .service(
                web::scope("/config")
                    .service(config_get)
                    .service(config_update),
            )
            .service(
                web::scope("/llm")
                    .service(llm_check),
            ),
    );
}

fn parse_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "1" | "on" | "yes")
}

fn is_real_upload(temp_file: &TempFile) -> bool {
    temp_file.size > 0 && temp_file.file_name.as_deref().is_some_and(|name| !name.is_empty())
}

fn upload_extension(temp_file: &TempFile) -> String {
    Path::new(temp_file.file_name.as_deref().unwrap_or(""))
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bin".to_string())
}

fn public_media_url(rel: &str) -> String {
    if rel.is_empty() {
        String::new()
    } else if rel.starts_with('/') || rel.starts_with("http") {
        rel.to_string()
    } else {
        format!("/data/{rel}")
    }
}

fn sponsored_view(ads: Ads) -> SponsoredItem {
    SponsoredItem {
        id: ads.id,
        description: ads.description,
        active: ads.active,
        media: public_media_url(&ads.media),
    }
}

#[derive(MultipartForm)]
struct UserForm {
    id: Text<i64>,
    username: Text<String>,
    name: Text<String>,
    back_story: Text<String>,
    avatar: Option<TempFile>,
}

#[derive(Deserialize)]
struct UserQuery {
    #[serde(default)]
    search: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct UserResponse {
    users: Vec<Character>,
    err: String,
}

#[get("")]
async fn user_search(db_pool: web::Data<DBPool>, queries: web::Query<UserQuery>) -> impl Responder {
    let mut users = Vec::new();
    let mut err = String::new();
    let cond = db_character::CharacterCond {
        room: None,
        search: if queries.search.is_empty() {
            None
        } else {
            Some(queries.search.clone())
        },
    };
    match db_character::search(&db_pool, &cond).await {
        Ok(c) => users = c,
        Err(e) => err = e.to_string(),
    }
    web::Json(UserResponse { users, err })
}

#[get("/{id}")]
async fn user_get(db_pool: web::Data<DBPool>, id: web::Path<i64>) -> impl Responder {
    let mut users = Vec::new();
    let mut err = String::new();
    match db_character::get(&db_pool, id.into_inner()).await {
        Ok(c) => users.push(c),
        Err(e) => err = e.to_string(),
    }
    web::Json(UserResponse { users, err })
}

#[get("/delete/{id}")]
async fn user_delete(
    db_pool: web::Data<DBPool>,
    config_data: web::Data<ConfigData>,
    id: web::Path<i64>,
) -> impl Responder {
    let user_id = id.into_inner();
    let config = config_data.config.read().await;
    let data_dir = PathBuf::from(&config.data_dir);

    if let Ok(user) = db_character::get(&db_pool, user_id).await {
        delete_file(&data_dir, &format!("avatar/{}.png", user.username)).await;
        delete_file(&data_dir, &format!("cover/{}.png", user.username)).await;
    }

    let res = if let Err(e) = db_character::delete(&db_pool, user_id).await {
        CommonMessage::from_err(e.to_string())
    } else {
        CommonMessage::from_msg(String::from("Success"))
    };
    web::Json(res)
}

#[post("")]
async fn user_update(
    db_pool: web::Data<DBPool>,
    config_data: web::Data<ConfigData>,
    MultipartForm(data): MultipartForm<UserForm>,
) -> impl Responder {
    let mut err = String::new();
    let mut msg = String::new();
    let config = config_data.config.read().await;
    let data_dir = PathBuf::from(&config.data_dir);
    let username = data.username.0.trim().to_string();
    let name = data.name.0.trim().to_string();
    let back_story = data.back_story.0;
    let id = data.id.0;

    if username.is_empty() || name.is_empty() {
        return web::Json(CommonMessage::from_err("Username and name are required".to_string()));
    }

    let mut description = String::new();
    let mut bio = Json(Bio::default());
    if id > 0 {
        if let Ok(old) = db_character::get(&db_pool, id).await {
            description = old.description.clone();
            bio = old.bio.clone();
            if old.username != username {
                let replacing_avatar = data.avatar.as_ref().is_some_and(is_real_upload);
                let old_avatar = data_dir.join("avatar").join(format!("{}.png", old.username));
                let new_avatar = data_dir.join("avatar").join(format!("{username}.png"));
                if old_avatar.exists() && !new_avatar.exists() && !replacing_avatar {
                    if let Err(e) = fs::rename(&old_avatar, &new_avatar).await {
                        error!("Failed to rename avatar {} -> {}: {}", old.username, username, e);
                    }
                } else if old_avatar.exists() {
                    delete_file(&data_dir, &format!("avatar/{}.png", old.username)).await;
                }
                let old_cover = data_dir.join("cover").join(format!("{}.png", old.username));
                let new_cover = data_dir.join("cover").join(format!("{username}.png"));
                if old_cover.exists() && !new_cover.exists() {
                    if let Err(e) = fs::rename(&old_cover, &new_cover).await {
                        error!("Failed to rename cover {} -> {}: {}", old.username, username, e);
                    }
                } else if old_cover.exists() {
                    delete_file(&data_dir, &format!("cover/{}.png", old.username)).await;
                }
            }
        }
    }

    let file_name = format!("{username}.png");
    // An unused file input arrives as an empty part. Ignore it so the stored avatar stays.
    if let Some(avatar) = data.avatar.filter(is_real_upload) {
        save_avatar(&data_dir, avatar, file_name.as_str()).await;
    }

    let character = Character {
        username,
        name,
        id,
        description,
        bio,
        back_story,
    };
    if character.id > 0 {
        if let Err(e) = db_character::update(&db_pool, &character).await {
            err = e.to_string();
        } else {
            msg = "Success".to_string();
        }
    } else if let Err(e) = db_character::insert(&db_pool, &character).await {
        err = e.to_string();
        error!("Failed to insert user: {}", e);
    } else {
        msg = "Success".to_string();
    }

    web::Json(CommonMessage::new(msg, err))
}

#[derive(MultipartForm)]
struct SponsoredForm {
    id: Text<i64>,
    description: Text<String>,
    active: Text<String>,
    media: Option<TempFile>,
}

#[derive(Deserialize)]
struct SponsoredQuery {
    active: Option<bool>,
}

#[derive(Serialize, Clone)]
struct SponsoredItem {
    id: i64,
    description: String,
    active: bool,
    media: String,
}

#[derive(Serialize)]
struct SponsoredResponse {
    ads: Vec<SponsoredItem>,
    err: String,
}

#[get("")]
async fn sponsored_search(db_pool: web::Data<DBPool>, queries: web::Query<SponsoredQuery>) -> impl Responder {
    let mut ads = Vec::new();
    let mut err = String::new();
    let cond = AdsCond { active: queries.active };
    match db_ads::search(&db_pool, &cond).await {
        Ok(rows) => ads = rows.into_iter().map(sponsored_view).collect(),
        Err(e) => err = e.to_string(),
    }
    web::Json(SponsoredResponse { ads, err })
}

#[get("/{id}")]
async fn sponsored_get(db_pool: web::Data<DBPool>, id: web::Path<i64>) -> impl Responder {
    let mut ads = Vec::new();
    let mut err = String::new();
    match db_ads::get(&db_pool, id.into_inner()).await {
        Ok(row) => ads.push(sponsored_view(row)),
        Err(e) => err = e.to_string(),
    }
    web::Json(SponsoredResponse { ads, err })
}

#[get("/delete/{id}")]
async fn sponsored_delete(
    db_pool: web::Data<DBPool>,
    config_data: web::Data<ConfigData>,
    id: web::Path<i64>,
) -> impl Responder {
    let ads_id = id.into_inner();
    let config = config_data.config.read().await;
    let data_dir = PathBuf::from(&config.data_dir);
    if let Ok(old) = db_ads::get(&db_pool, ads_id).await {
        delete_file(&data_dir, &old.media).await;
    }
    let res = if let Err(e) = db_ads::delete(&db_pool, ads_id).await {
        CommonMessage::from_err(e.to_string())
    } else {
        CommonMessage::from_msg(String::from("Success"))
    };
    web::Json(res)
}

#[post("")]
async fn sponsored_update(
    db_pool: web::Data<DBPool>,
    config_data: web::Data<ConfigData>,
    MultipartForm(data): MultipartForm<SponsoredForm>,
) -> impl Responder {
    let mut err = String::new();
    let mut msg = String::new();
    let config = config_data.config.read().await;
    let data_dir = PathBuf::from(&config.data_dir);
    let description = data.description.0.trim().to_string();
    if description.is_empty() {
        return web::Json(CommonMessage::from_err("Title is required".to_string()));
    }

    let mut ads = Ads {
        id: data.id.0,
        description,
        active: parse_bool(&data.active.0),
        media: String::new(),
    };

    if ads.id > 0 {
        if let Ok(old) = db_ads::get(&db_pool, ads.id).await {
            ads.media = old.media;
        }
        if let Err(e) = db_ads::update(&db_pool, &ads).await {
            err = e.to_string();
            return web::Json(CommonMessage::new(msg, err));
        }
        msg = "Success".to_string();
    } else {
        match db_ads::insert(&db_pool, &ads).await {
            Ok(id) => {
                ads.id = id;
                msg = "Success".to_string();
            }
            Err(e) => {
                err = e.to_string();
                error!("Failed to insert sponsored: {}", e);
                return web::Json(CommonMessage::new(msg, err));
            }
        }
    }

    if let Some(file) = data.media
        && is_real_upload(&file)
    {
        let ext = upload_extension(&file);
        let saved_name = format!("{}.{}", ads.id, ext);
        let rel = format!("ads/{saved_name}");
        if !ads.media.is_empty() && ads.media != rel {
            delete_file(&data_dir, &ads.media).await;
        }
        let ads_dir = data_dir.join("ads");
        match save_file_overwrite(&ads_dir, file, &saved_name).await {
            Ok(_) => {
                ads.media = rel;
                if let Err(e) = db_ads::update(&db_pool, &ads).await {
                    err = e.to_string();
                }
            }
            Err(e) => err = e.to_string(),
        }
    }

    web::Json(CommonMessage::new(msg, err))
}

#[derive(Deserialize)]
struct RelationForm {
    #[serde(default)]
    id: i64,
    from_character: i64,
    to_character: i64,
    relation: String,
}

#[derive(Deserialize)]
struct RelationQuery {
    character: Option<i64>,
}

#[derive(Serialize)]
struct RelationResponse {
    relations: Vec<Relation>,
    err: String,
}

#[get("")]
async fn relation_search(db_pool: web::Data<DBPool>, queries: web::Query<RelationQuery>) -> impl Responder {
    let mut relations = Vec::new();
    let mut err = String::new();
    let cond = RelationCond {
        character: queries.character.filter(|id| *id > 0),
    };
    match db_relation::search(&db_pool, &cond).await {
        Ok(rows) => relations = rows,
        Err(e) => err = e.to_string(),
    }
    web::Json(RelationResponse { relations, err })
}

#[get("/{id}")]
async fn relation_get(db_pool: web::Data<DBPool>, id: web::Path<i64>) -> impl Responder {
    let mut relations = Vec::new();
    let mut err = String::new();
    match db_relation::get(&db_pool, id.into_inner()).await {
        Ok(row) => relations.push(row),
        Err(e) => err = e.to_string(),
    }
    web::Json(RelationResponse { relations, err })
}

#[get("/delete/{id}")]
async fn relation_delete(db_pool: web::Data<DBPool>, id: web::Path<i64>) -> impl Responder {
    let res = if let Err(e) = db_relation::delete(&db_pool, id.into_inner()).await {
        CommonMessage::from_err(e.to_string())
    } else {
        CommonMessage::from_msg(String::from("Success"))
    };
    web::Json(res)
}

#[post("")]
async fn relation_update(db_pool: web::Data<DBPool>, body: web::Json<RelationForm>) -> impl Responder {
    let relation_text = body.relation.trim().to_string();
    if relation_text.is_empty() {
        return web::Json(CommonMessage::from_err("Relation is required".to_string()));
    }
    if body.from_character <= 0 || body.to_character <= 0 {
        return web::Json(CommonMessage::from_err("Both characters are required".to_string()));
    }
    if body.from_character == body.to_character {
        return web::Json(CommonMessage::from_err(
            "A character cannot be related to themselves".to_string(),
        ));
    }

    let relation = Relation {
        id: body.id,
        from_character: body.from_character,
        to_character: body.to_character,
        relation: relation_text,
        ..Relation::default()
    };

    let mut err = String::new();
    let mut msg = String::new();
    if relation.id > 0 {
        if let Err(e) = db_relation::update(&db_pool, &relation).await {
            err = e.to_string();
        } else {
            msg = "Success".to_string();
        }
    } else if let Err(e) = db_relation::insert(&db_pool, &relation).await {
        err = e.to_string();
        error!("Failed to insert relation: {}", e);
    } else {
        msg = "Success".to_string();
    }

    web::Json(CommonMessage::new(msg, err))
}

#[derive(Serialize)]
struct ConfigResponse {
    config: Config,
    /// File this process loaded and will overwrite on save.
    path: String,
    err: String,
}

fn config_file_path(path: &std::path::Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

#[get("")]
async fn config_get(config_data: web::Data<ConfigData>) -> impl Responder {
    let config = config_data.config.read().await.clone();
    web::Json(ConfigResponse {
        config,
        path: config_file_path(&config_data.config_path),
        err: String::new(),
    })
}

/// Check one LLM server with the URL and key sent from the settings row, not the saved config.
#[post("check")]
async fn llm_check(body: web::Json<LlmServer>) -> impl Responder {
    let server = body.into_inner();
    let url = server.url.trim();
    if url.is_empty() {
        return web::Json(CommonMessage::from_err("Server URL is required".to_string()));
    }
    match crate::llm::chat_completion(url, &server.api_key, "ping").await {
        Ok(reply) => web::Json(CommonMessage::from_msg(format!("Connected. Reply: {reply}"))),
        Err(e) => web::Json(CommonMessage::from_err(e.to_string())),
    }
}

#[post("")]
async fn config_update(config_data: web::Data<ConfigData>, body: web::Json<Config>) -> impl Responder {
    let new_config = body.into_inner();
    if new_config.data_dir.trim().is_empty() {
        return web::Json(CommonMessage::from_err("Data directory is required".to_string()));
    }
    if new_config.listen_addr.trim().is_empty() {
        return web::Json(CommonMessage::from_err("Listen address is required".to_string()));
    }
    if new_config.listen_port == 0 || new_config.listen_port > 65535 {
        return web::Json(CommonMessage::from_err("Listen port must be 1-65535".to_string()));
    }
    if new_config.api.per_page == 0 {
        return web::Json(CommonMessage::from_err("API per page must be greater than 0".to_string()));
    }

    let res = match config_data.apply(new_config).await {
        Ok(()) => CommonMessage::from_msg(String::from("Success")),
        Err(e) => {
            error!("Failed to save config: {}", e);
            CommonMessage::from_err(e.to_string())
        }
    };
    web::Json(res)
}
