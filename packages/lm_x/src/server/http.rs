use std::{
  collections::hash_map::DefaultHasher,
  hash::Hasher,
  io::Read,
  path::{Path, PathBuf},
  sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
  },
};

use axum::{
  Json, Router,
  extract::{DefaultBodyLimit, Multipart, State},
  http::{HeaderMap, StatusCode, header::AUTHORIZATION},
  response::IntoResponse,
  routing::{get, post},
};
use serde_json::{Value, json};
use tokio::{fs, io::AsyncWriteExt, sync::Mutex};

use crate::{
  server::ServerConfig,
  util::{MyError, MyResult, command_output},
};

static UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct AppState {
  config: Arc<ServerConfig>,
  deploy_lock: Arc<Mutex<()>>,
}

pub async fn run(config: ServerConfig, port: u16) -> MyResult<()> {
  let state = AppState {
    config: Arc::new(config),
    deploy_lock: Arc::new(Mutex::new(())),
  };
  let app = Router::new()
    .route("/upload", post(upload))
    .route("/health", get(|| async { "ok" }))
    .layer(DefaultBodyLimit::max(2 * 1024 * 1024 * 1024))
    .with_state(state);

  let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
  command_output(format!("部署服务已启动: http://0.0.0.0:{port}/upload"));
  command_output("解压目录: 使用包类型作为目录（相对于当前进程目录）");

  axum::serve(listener, app).await?;
  Ok(())
}

async fn upload(
  State(state): State<AppState>,
  headers: HeaderMap,
  mut multipart: Multipart,
) -> impl IntoResponse {
  if let Err(err) = check_token(&state.config, &headers) {
    return (
      StatusCode::UNAUTHORIZED,
      Json(json!({ "ok": false, "error": err.to_string() })),
    );
  }

  match handle_upload(state, &mut multipart).await {
    Ok(body) => (StatusCode::OK, Json(body)),
    Err(err) => {
      command_output(format!("上传处理失败: {err}"));
      (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": err.to_string() })),
      )
    }
  }
}

async fn handle_upload(state: AppState, multipart: &mut Multipart) -> MyResult<Value> {
  let mut temp_path: Option<PathBuf> = None;
  let mut original_name = String::new();

  while let Some(mut field) = multipart
    .next_field()
    .await
    .map_err(|e| MyError::Msg(format!("读取上传内容失败: {e}")))?
  {
    if field.name() != Some("file") {
      continue;
    }

    original_name = field.file_name().unwrap_or("upload.tar.gz").to_string();
    package_type(archive_file_name(&original_name))?;
    let temp = std::env::temp_dir().join(format!(
      "lm_x_upload_{}_{}_{}.tar.gz",
      std::process::id(),
      chrono::Local::now().timestamp_millis(),
      UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&temp).await?;
    while let Some(chunk) = field
      .chunk()
      .await
      .map_err(|e| MyError::Msg(format!("读取上传内容失败: {e}")))?
    {
      file.write_all(&chunk).await?;
    }
    file.flush().await?;
    temp_path = Some(temp);
    break;
  }

  let Some(temp) = temp_path else {
    return Err("未接收到 file 字段".into());
  };

  let archive_name = archive_file_name(&original_name).to_string();
  let deploy_dir = PathBuf::from(package_type(&archive_name)?);
  command_output(format!(
    "收到部署包 {original_name}，开始解压到 {}",
    deploy_dir.display()
  ));
  let process_result = {
    let _guard = state.deploy_lock.lock().await;
    let temp = temp.clone();
    let deploy_dir = deploy_dir.clone();
    tokio::task::spawn_blocking(move || process_upload(&temp, &deploy_dir, &archive_name)).await
  };

  let _ = fs::remove_file(&temp).await;
  let outcome =
    process_result.map_err(|e| MyError::Msg(format!("部署包处理任务执行失败: {e}")))??;
  let message = if outcome.cache_hit && outcome.already_deployed {
    command_output(format!(
      "检测到重复上传的部署包 {original_name}，当前版本已部署，跳过解压"
    ));
    "检测到重复上传的包，当前版本已经部署，无需重复解压"
  } else if outcome.cache_hit {
    command_output(format!(
      "检测到重复上传的部署包 {original_name}，使用缓存包解压"
    ));
    "检测到重复上传的包，已使用缓存包完成解压部署"
  } else if outcome.already_deployed {
    command_output(format!(
      "部署包 {original_name} 与当前部署内容相同，跳过解压"
    ));
    "该包内容已经部署，无需重复解压"
  } else {
    command_output(format!("部署包 {original_name} 解压完成"));
    "部署包已解压"
  };

  Ok(json!({
    "ok": true,
    "file": original_name,
    "deployDir": deploy_dir,
    "cacheHit": outcome.cache_hit,
    "alreadyDeployed": outcome.already_deployed,
    "message": message,
  }))
}

fn check_token(config: &ServerConfig, headers: &HeaderMap) -> MyResult<()> {
  let Some(expected) = config.token.as_deref().filter(|x| !x.is_empty()) else {
    return Ok(());
  };
  let provided = headers
    .get(AUTHORIZATION)
    .and_then(|x| x.to_str().ok())
    .and_then(|x| x.strip_prefix("Bearer "))
    .unwrap_or_default();

  if provided != expected {
    return Err("认证失败".into());
  }
  Ok(())
}

fn extract(src: &Path, dst: &Path, archive_name: &str) -> MyResult<()> {
  let file = std::fs::File::open(src)?;
  let decoder = flate2::read::GzDecoder::new(file);
  let mut archive = tar::Archive::new(decoder);
  std::fs::create_dir_all(dst)?;
  clear_dir_contents(dst)?;
  archive.unpack(dst)?;
  std::fs::copy(src, dst.join(archive_name))?;
  Ok(())
}

struct UploadOutcome {
  cache_hit: bool,
  already_deployed: bool,
}

fn process_upload(src: &Path, deploy_dir: &Path, archive_name: &str) -> MyResult<UploadOutcome> {
  let cache_dir = deploy_cache_dir(deploy_dir);
  std::fs::create_dir_all(&cache_dir)?;

  let upload_hash = file_hash(src)?;
  let cache_archive = cache_dir.join(archive_name);
  let cache_hash_path = cache_dir.join(format!("{archive_name}.hash"));
  let cached_hash = read_hash(&cache_hash_path)?;
  let cache_hit = cached_hash.as_deref() == Some(&upload_hash) && files_equal(src, &cache_archive)?;
  if !cache_hit {
    std::fs::copy(src, &cache_archive)?;
    std::fs::write(&cache_hash_path, &upload_hash)?;
  }

  let current_archive = cache_dir.join("current.tar.gz");
  let current_hash = read_hash(&cache_dir.join("current.hash"))?;
  if current_hash.as_deref() == Some(&upload_hash) && files_equal(&cache_archive, &current_archive)?
  {
    return Ok(UploadOutcome {
      cache_hit,
      already_deployed: true,
    });
  }

  extract(&cache_archive, deploy_dir, archive_name)?;
  std::fs::copy(&cache_archive, &current_archive)?;
  std::fs::write(cache_dir.join("current.hash"), &upload_hash)?;
  Ok(UploadOutcome {
    cache_hit,
    already_deployed: false,
  })
}

fn deploy_cache_dir(deploy_dir: &Path) -> PathBuf {
  let parent = deploy_dir
    .parent()
    .filter(|parent| !parent.as_os_str().is_empty())
    .unwrap_or_else(|| Path::new("."));
  let name = deploy_dir
    .file_name()
    .map(|name| name.to_string_lossy())
    .unwrap_or_else(|| "deploy".into());
  parent.join(format!(".{name}.lm_x_cache"))
}

fn read_hash(path: &Path) -> MyResult<Option<String>> {
  match std::fs::read_to_string(path) {
    Ok(hash) => Ok(Some(hash)),
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(err) => Err(err.into()),
  }
}

fn file_hash(path: &Path) -> MyResult<String> {
  let mut file = std::fs::File::open(path)?;
  let mut hasher = DefaultHasher::new();
  let mut buffer = [0; 64 * 1024];
  loop {
    let count = file.read(&mut buffer)?;
    if count == 0 {
      break;
    }
    hasher.write(&buffer[..count]);
  }
  Ok(format!("{:016x}", hasher.finish()))
}

fn files_equal(left: &Path, right: &Path) -> MyResult<bool> {
  let mut left = match std::fs::File::open(left) {
    Ok(file) => file,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
    Err(err) => return Err(err.into()),
  };
  let mut right = match std::fs::File::open(right) {
    Ok(file) => file,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
    Err(err) => return Err(err.into()),
  };
  if left.metadata()?.len() != right.metadata()?.len() {
    return Ok(false);
  }

  let mut left_buffer = [0; 64 * 1024];
  let mut right_buffer = [0; 64 * 1024];
  loop {
    let left_len = left.read(&mut left_buffer)?;
    let right_len = right.read(&mut right_buffer)?;
    if left_len != right_len || left_buffer[..left_len] != right_buffer[..right_len] {
      return Ok(false);
    }
    if left_len == 0 {
      return Ok(true);
    }
  }
}

fn archive_file_name(name: &str) -> &str {
  let name = name
    .rsplit(['/', '\\'])
    .find(|part| !part.is_empty())
    .unwrap_or("upload.tar.gz");
  if name == "." || name == ".." {
    "upload.tar.gz"
  } else {
    name
  }
}

fn package_type(name: &str) -> MyResult<&str> {
  let stem = name
    .strip_suffix(".tar.gz")
    .ok_or("部署包文件名必须以 .tar.gz 结尾")?;
  let (package_type, timestamp) = stem
    .split_once('_')
    .ok_or("部署包文件名格式应为 包类型_YY_MMDD_HHMM.tar.gz，例如 gysy_26_1208_1531.tar.gz")?;

  if package_type.is_empty()
    || !package_type
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric())
  {
    return Err(
      "部署包文件名第一个下划线前必须是仅包含字母和数字的包类型，例如 gysy_26_1208_1531.tar.gz"
        .into(),
    );
  }

  if chrono::NaiveDateTime::parse_from_str(timestamp, "%y_%m%d_%H%M").is_err() {
    return Err("部署包文件名中的日期时间无效，应为 YY_MMDD_HHMM".into());
  }

  Ok(package_type)
}

fn clear_dir_contents(dir: &Path) -> MyResult<()> {
  for entry in std::fs::read_dir(dir)? {
    let entry = entry?;
    let path = entry.path();
    let file_type = entry.file_type()?;

    if file_type.is_dir() || (file_type.is_symlink() && path.is_dir()) {
      std::fs::remove_dir_all(path)?;
    } else {
      std::fs::remove_file(path)?;
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::{archive_file_name, deploy_cache_dir, extract, package_type, process_upload};
  use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
  };

  static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

  fn create_test_archive(path: &Path, member_name: &str, content: &[u8]) {
    let encoder = flate2::write::GzEncoder::new(
      fs::File::create(path).unwrap(),
      flate2::Compression::default(),
    );
    let mut archive = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    archive
      .append_data(&mut header, member_name, content)
      .unwrap();
    archive.into_inner().unwrap().finish().unwrap();
  }

  #[test]
  fn extract_replaces_existing_deploy_contents() {
    let dir = std::env::temp_dir().join(format!(
      "lm_x_clear_test_{}_{}",
      std::process::id(),
      TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let deploy_dir = dir.join("deploy");
    fs::create_dir_all(&deploy_dir).unwrap();
    fs::write(deploy_dir.join("stale.txt"), "old").unwrap();

    let archive_path = dir.join("bundle.tar.gz");
    let content = b"new";
    create_test_archive(&archive_path, "new.txt", content);

    let archive_bytes = fs::read(&archive_path).unwrap();
    extract(&archive_path, &deploy_dir, "bundle.tar.gz").unwrap();

    assert!(!deploy_dir.join("stale.txt").exists());
    assert_eq!(fs::read(deploy_dir.join("new.txt")).unwrap(), content);
    assert_eq!(
      fs::read(deploy_dir.join("bundle.tar.gz")).unwrap(),
      archive_bytes
    );
    fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn extract_creates_missing_deploy_dir() {
    let dir = std::env::temp_dir().join(format!(
      "lm_x_create_test_{}_{}",
      std::process::id(),
      TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let deploy_dir = dir.join("gysy");

    let archive_path = dir.join("bundle.tar.gz");
    create_test_archive(&archive_path, "new.txt", b"new");

    extract(&archive_path, &deploy_dir, "gysy_26_1208_1531.tar.gz").unwrap();

    assert_eq!(fs::read(deploy_dir.join("new.txt")).unwrap(), b"new");
    fs::remove_dir_all(dir).unwrap();
  }
  #[test]
  fn process_upload_caches_package_and_skips_duplicate_deployment() {
    let dir = std::env::temp_dir().join(format!(
      "lm_x_upload_cache_test_{}_{}",
      std::process::id(),
      TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let deploy_dir = dir.join("deploy");
    fs::create_dir_all(&deploy_dir).unwrap();

    let archive_path = dir.join("bundle.tar.gz");
    create_test_archive(&archive_path, "new.txt", b"new");

    let first = process_upload(&archive_path, &deploy_dir, "bundle_26_1208_1531.tar.gz").unwrap();
    assert!(!first.cache_hit);
    assert!(!first.already_deployed);
    assert!(
      deploy_cache_dir(&deploy_dir)
        .join("bundle_26_1208_1531.tar.gz")
        .is_file()
    );

    fs::write(deploy_dir.join("keep.txt"), "keep").unwrap();
    let duplicate =
      process_upload(&archive_path, &deploy_dir, "bundle_26_1208_1531.tar.gz").unwrap();
    assert!(duplicate.cache_hit);
    assert!(duplicate.already_deployed);
    assert_eq!(
      fs::read_to_string(deploy_dir.join("keep.txt")).unwrap(),
      "keep"
    );

    let second_archive = dir.join("second.tar.gz");
    create_test_archive(&second_archive, "new.txt", b"second");
    let second =
      process_upload(&second_archive, &deploy_dir, "bundle_26_1208_1532.tar.gz").unwrap();
    assert!(!second.cache_hit);
    assert!(!second.already_deployed);
    assert!(
      deploy_cache_dir(&deploy_dir)
        .join("bundle_26_1208_1531.tar.gz")
        .is_file()
    );
    assert!(
      deploy_cache_dir(&deploy_dir)
        .join("bundle_26_1208_1532.tar.gz")
        .is_file()
    );
    assert_eq!(fs::read(deploy_dir.join("new.txt")).unwrap(), b"second");

    let cached_redeploy =
      process_upload(&archive_path, &deploy_dir, "bundle_26_1208_1531.tar.gz").unwrap();
    assert!(cached_redeploy.cache_hit);
    assert!(!cached_redeploy.already_deployed);
    assert_eq!(fs::read(deploy_dir.join("new.txt")).unwrap(), b"new");

    fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn archive_file_name_uses_only_safe_basename() {
    assert_eq!(archive_file_name(r"..\..\bundle.tar.gz"), "bundle.tar.gz");
    assert_eq!(archive_file_name("../"), "upload.tar.gz");
  }

  #[test]
  fn package_name_requires_type_and_timestamp() {
    assert_eq!(package_type("gysy_26_1208_1531.tar.gz").unwrap(), "gysy");
    assert_eq!(
      package_type("gysy26_26_1208_1531.tar.gz").unwrap(),
      "gysy26"
    );
    assert!(package_type("gy-sy_26_1208_1531.tar.gz").is_err());
    assert!(package_type("_26_1208_1531.tar.gz").is_err());
    assert!(package_type("gysy_latest.tar.gz").is_err());
    assert!(package_type("gysy_26_1328_1531.tar.gz").is_err());
  }
}
