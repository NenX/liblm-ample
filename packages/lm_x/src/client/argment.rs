use std::fmt::Display;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Cli {
  #[command(subcommand)]
  pub command: SubCmd,
}
#[derive(Args, Clone, Copy, Default, Debug)]
pub struct InstallArgs {
  /// 代理的本地端口
  #[arg(short, long)]
  pub port: u16,
  /// 暴露端口号
  #[arg(short, long)]
  pub export: Option<u16>,
}

#[derive(Args, Clone, Debug, Default)]
pub struct UploadArgs {
  /// 部署服务地址，例如 http://192.168.1.10:9527
  #[arg(short, long)]
  pub server: Option<String>,
  /// 上传认证 token（服务端配置了 token 时需要）
  #[arg(short, long)]
  pub token: Option<String>,
  /// 直接指定要上传的包（文件名或路径），不传则交互选择
  #[arg(short, long)]
  pub package: Option<String>,
  /// 默认上传 latest 文件指向的包，该包不存在时再交互选择
  #[arg(short, long)]
  pub latest: bool,
}

#[derive(Args, Clone, Debug, Default)]
pub struct ServeArgs {
  /// 监听端口，默认读取配置文件中的 port，未配置时使用 9527
  #[arg(short, long)]
  pub port: Option<u16>,
  /// 配置文件路径，默认为进程目录下的 lm_x.config.json
  #[arg(short, long)]
  pub config: Option<String>,
}

#[derive(Subcommand, Clone, Debug)]
pub enum SubCmd {
  /// 安装依赖
  Install,
  /// 打包本地项目并压缩
  Build,
  Start,
  /// 上传 lm_packet 目录下的 tar.gz 包到部署服务器
  Upload(UploadArgs),
  /// 在服务器启动 HTTP 服务，接收并解压上传的 tar.gz 包
  Serve(ServeArgs),
  /// 取颜色
  DoctorRm,
  /// 更新本地 GitHub Host，加快访问速度
  Doctor,
  /// 库开发准备
  LibDev,
}

impl SubCmd {
  pub fn to_vec() -> Vec<Self> {
    vec![
      SubCmd::Start,
      SubCmd::Build,
      SubCmd::Install,
      SubCmd::Upload(UploadArgs::default()),
      SubCmd::Serve(ServeArgs::default()),
      SubCmd::Doctor,
      SubCmd::DoctorRm,
      SubCmd::LibDev,
    ]
  }
}
impl Display for SubCmd {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      SubCmd::Install => write!(f, "安装依赖"),
      SubCmd::Build => write!(f, "build"),
      SubCmd::Start => write!(f, "start"),
      SubCmd::Upload(_) => write!(f, "上传部署包"),
      SubCmd::Serve(_) => write!(f, "serve"),
      SubCmd::DoctorRm => write!(f, "移除环境依赖"),
      SubCmd::Doctor => write!(f, "环境检测"),
      SubCmd::LibDev => write!(f, "库开发准备"),
    }
  }
}
