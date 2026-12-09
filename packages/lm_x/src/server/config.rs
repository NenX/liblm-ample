use std::{
  fs::OpenOptions,
  io::Write,
  path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::util::{MyError, MyResult};

/// 默认配置文件，读取进程当前目录下的同名文件
pub const DEFAULT_CONFIG_FILE: &str = "lm_x.config.json";
/// 默认监听端口
pub const DEFAULT_PORT: u16 = 9527;

const DEFAULT_CONFIG: &str = r#"{
  "deployDir": "./dist",
  "port": 9527,
  "token": ""
}"#;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
  /// 解压目标目录，相对路径基于进程当前目录
  #[serde(alias = "deploy_dir")]
  pub deploy_dir: PathBuf,
  /// 监听端口，优先级低于启动参数
  #[serde(default)]
  pub port: Option<u16>,
  /// 上传认证 token，为空时不校验
  #[serde(default)]
  pub token: Option<String>,
}

impl ServerConfig {
  pub fn load(path: Option<&str>) -> MyResult<Self> {
    let (path, create_if_missing) = match path {
      Some(path) => (PathBuf::from(path), false),
      None => (std::env::current_dir()?.join(DEFAULT_CONFIG_FILE), true),
    };

    Self::load_path(&path, create_if_missing)
  }

  fn load_path(path: &Path, create_if_missing: bool) -> MyResult<Self> {
    if !path.is_file() {
      if !create_if_missing {
        return Err(MyError::Msg(format!(
          "未找到配置文件 {}，请检查配置文件路径",
          path.display()
        )));
      }

      match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
          file.write_all(DEFAULT_CONFIG.as_bytes())?;
          println!("未找到默认配置文件，已创建并使用: {}", path.display());
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && path.is_file() => {}
        Err(err) => return Err(err.into()),
      }
    }

    let text = std::fs::read_to_string(path)?;
    let config = serde_json::from_str::<Self>(&text)?;
    Ok(config)
  }
}

#[cfg(test)]
mod tests {
  use super::{DEFAULT_CONFIG_FILE, ServerConfig};
  use std::{
    fs,
    sync::atomic::{AtomicU64, Ordering},
  };

  static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

  #[test]
  fn load_creates_missing_default_config() {
    let dir = std::env::temp_dir().join(format!(
      "lm_x_config_test_{}_{}",
      std::process::id(),
      TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DEFAULT_CONFIG_FILE);

    let config = ServerConfig::load_path(&path, true).unwrap();

    assert!(path.is_file());
    assert_eq!(config.deploy_dir, std::path::Path::new("./dist"));
    assert_eq!(config.port, Some(9527));
    assert_eq!(config.token.as_deref(), Some(""));
    fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn load_does_not_create_missing_explicit_config() {
    let dir = std::env::temp_dir().join(format!(
      "lm_x_explicit_config_test_{}_{}",
      std::process::id(),
      TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("missing.json");

    assert!(ServerConfig::load_path(&path, false).is_err());
    assert!(!path.exists());
    fs::remove_dir_all(dir).unwrap();
  }
}
