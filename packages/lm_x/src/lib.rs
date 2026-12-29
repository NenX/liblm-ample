#![deny(clippy::all)]

mod client;
mod server;
mod util;

use napi_derive::napi;

#[napi]
pub fn plus_100(input: u32) -> u32 {
  input + 100
}

#[napi]
pub async fn cli(args: Vec<String>) -> napi::Result<client::A> {
  client::cli_handler(args)
    .await
    .map_err(|e| napi::Error::from_reason(e.to_string()))
}
#[napi]
pub async fn prompt() -> napi::Result<()> {
  client::prompt_handle()
    .await
    .map_err(|e| napi::Error::from_reason(e.to_string()))
}

#[napi]
pub fn gui() -> napi::Result<()> {
  client::run_gui().map_err(|e| napi::Error::from_reason(e.to_string()))
}

/// 在服务器启动 HTTP 服务，接收 tar.gz 部署包并解压到配置文件指定的目录。
///
/// - `port`: 监听端口，优先级高于配置文件
/// - `config`: 配置文件路径，默认读取进程目录下的 `lm_x.config.json`
#[napi]
pub async fn serve(port: Option<u16>, config: Option<String>) -> napi::Result<()> {
  let config = server::ServerConfig::load(config.as_deref())
    .map_err(|e| napi::Error::from_reason(e.to_string()))?;
  let port = port.or(config.port).unwrap_or(server::DEFAULT_PORT);

  server::run(config, port)
    .await
    .map_err(|e| napi::Error::from_reason(e.to_string()))
}
