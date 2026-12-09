use crate::{
  client::argment::ServeArgs,
  server::{self, DEFAULT_PORT, ServerConfig},
  util::MyResult,
};

/// 在服务器启动 HTTP 服务，接收上传的 tar.gz 包并解压到配置文件指定的目录
pub async fn do_serve(args: &ServeArgs) -> MyResult<()> {
  let config = ServerConfig::load(args.config.as_deref())?;
  let port = args.port.or(config.port).unwrap_or(DEFAULT_PORT);

  server::run(config, port).await
}
