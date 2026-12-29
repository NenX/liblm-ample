use std::path::{Path, PathBuf};
use std::time::Duration;

use inquire::Select;

use crate::{
  client::argment::UploadArgs,
  util::{LATEST_PACK, MyError, MyResult, PACK_DIR, PACK_DIR_ALIAS, command_output},
};

/// 上传本地 lm_packet 目录下的 tar.gz 包到部署服务器
pub async fn do_upload(args: &UploadArgs) -> MyResult<()> {
  let pack_path = select_package(args).await?;
  let server = resolve_server(args).await?;
  let client = reqwest::Client::new();
  check_server_health(&client, &server).await?;
  let token = args
    .token
    .clone()
    .or_else(|| std::env::var("LM_X_TOKEN").ok());

  let file_name = pack_path
    .file_name()
    .map(|x| x.to_string_lossy().to_string())
    .unwrap_or_else(|| "upload.tar.gz".to_string());
  let bytes = tokio::fs::read(&pack_path).await?;
  let size = bytes.len();
  let part = reqwest::multipart::Part::bytes(bytes).file_name(file_name.clone());
  let form = reqwest::multipart::Form::new().part("file", part);

  let url = format!("{server}/upload");
  let mut request = client.post(&url).multipart(form);
  if let Some(token) = token.filter(|x| !x.is_empty()) {
    request = request.bearer_auth(token);
  }

  command_output(format!(
    "正在上传 {}（{:.2} MB）到 {}",
    file_name,
    size as f64 / 1024.0 / 1024.0,
    url
  ));

  let response = request
    .send()
    .await
    .map_err(|e| MyError::Msg(format!("请求部署服务失败: {e}")))?;
  let status = response.status();
  let body = response
    .text()
    .await
    .map_err(|e| MyError::Msg(format!("读取部署服务响应失败: {e}")))?;

  if !status.is_success() {
    return Err(format!("上传失败（HTTP {status}）: {body}").into());
  }

  if let Ok(response) = serde_json::from_str::<serde_json::Value>(&body)
    && let Some(message) = response.get("message").and_then(serde_json::Value::as_str)
  {
    command_output(message);
    return Ok(());
  }

  command_output(format!("上传成功: {body}"));
  Ok(())
}

async fn check_server_health(client: &reqwest::Client, server: &str) -> MyResult<()> {
  let url = format!("{server}/health");
  let response = client
    .get(&url)
    .timeout(Duration::from_secs(5))
    .send()
    .await
    .map_err(|e| MyError::Msg(format!("部署服务健康检查失败（{url}）: {e}")))?;

  if !response.status().is_success() {
    return Err(format!("部署服务健康检查失败（HTTP {}）", response.status()).into());
  }

  Ok(())
}

async fn resolve_server(args: &UploadArgs) -> MyResult<String> {
  let server = match args.server.clone() {
    Some(server) => server,
    None => inquire::Text::new("请输入部署服务地址")
      .with_default("http://127.0.0.1:9527")
      .prompt()
      .map_err(|_| "已取消上传")?,
  };
  let server = server.trim().trim_end_matches('/').to_string();
  if server.is_empty() {
    return Err("部署服务地址不能为空".into());
  }
  Ok(server)
}

async fn select_package(args: &UploadArgs) -> MyResult<PathBuf> {
  let dir = pack_dir();
  if let Some(package) = args.package.as_deref() {
    let path = Path::new(package);
    let path = if path.is_file() {
      path.to_path_buf()
    } else {
      dir.join(package)
    };
    if !path.is_file() {
      return Err(format!("未找到指定的部署包: {}", path.display()).into());
    }
    return Ok(path);
  }

  if !dir.is_dir() {
    return Err(format!("未找到 {PACK_DIR} 目录，请先执行 build").into());
  }

  let mut entries = tokio::fs::read_dir(dir).await?;
  let mut packages = Vec::new();
  while let Some(entry) = entries.next_entry().await? {
    let path = entry.path();
    if path
      .file_name()
      .and_then(|x| x.to_str())
      .is_some_and(|x| x.ends_with(".tar.gz"))
    {
      packages.push(path);
    }
  }
  packages.sort();

  if packages.is_empty() {
    return Err(format!("{PACK_DIR} 目录下没有 tar.gz 包，请先执行 build").into());
  }

  let names: Vec<String> = packages
    .iter()
    .map(|x| x.file_name().unwrap().to_string_lossy().to_string())
    .collect();
  let latest = tokio::fs::read_to_string(dir.join(LATEST_PACK))
    .await
    .ok()
    .map(|x| x.trim().to_string());
  if args.latest {
    if let Some(latest_path) = latest
      .as_deref()
      .and_then(|latest| find_latest_package(latest, &packages))
    {
      let latest_name = latest_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
      command_output(format!("使用 latest 指向的包: {latest_name}"));
      return Ok(latest_path.clone());
    }
    command_output("latest 指向的包不存在，请手动选择要上传的包");
  }

  let start = latest
    .and_then(|latest| names.iter().position(|x| x == &latest))
    .unwrap_or(names.len() - 1);

  let selected = Select::new("请选择要上传的部署包", names.clone())
    .with_starting_cursor(start)
    .prompt();
  let Ok(name) = selected else {
    std::process::exit(0)
  };
  let index = names.iter().position(|x| x == &name).unwrap();

  Ok(packages[index].clone())
}

fn find_latest_package<'a>(latest: &str, packages: &'a [PathBuf]) -> Option<&'a PathBuf> {
  packages.iter().find(|path| {
    path
      .file_name()
      .and_then(|name| name.to_str())
      .is_some_and(|name| name == latest)
  })
}

fn pack_dir() -> &'static Path {
  let dir = Path::new(PACK_DIR);
  if dir.is_dir() {
    return dir;
  }
  let alias = Path::new(PACK_DIR_ALIAS);
  if alias.is_dir() { alias } else { dir }
}

#[cfg(test)]
mod tests {
  use super::{check_server_health, find_latest_package};
  use std::path::PathBuf;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  #[test]
  fn latest_package_matches_the_latest_filename() {
    let packages = vec![
      PathBuf::from("lm_packet/older.tar.gz"),
      PathBuf::from("lm_packet/latest.tar.gz"),
    ];

    assert_eq!(
      find_latest_package("latest.tar.gz", &packages),
      Some(&packages[1])
    );
    assert_eq!(find_latest_package("missing.tar.gz", &packages), None);
  }

  async fn start_health_response(status: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut request = [0; 1024];
      let _ = stream.read(&mut request).await;
      let response = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
      stream.write_all(response.as_bytes()).await.unwrap();
    });
    format!("http://{address}")
  }

  #[tokio::test]
  async fn health_check_accepts_success_status() {
    let server = start_health_response("200 OK").await;

    check_server_health(&reqwest::Client::new(), &server)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn health_check_rejects_failure_status() {
    let server = start_health_response("503 Service Unavailable").await;

    assert!(
      check_server_health(&reqwest::Client::new(), &server)
        .await
        .is_err()
    );
  }
}
