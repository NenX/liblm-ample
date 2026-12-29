# `@lm_fe/lm_x` +4+

> lm_fe 工具

## 安装

```bash
npm install -g pnpm @lm_fe/lm_x@latest
```

# 使用

```bash
lm_x # 直接运行, 下拉选择
lm_x gui # 打开 Slint 图形界面
lm_x doctor # 检测环境
lm_x start # 开发运行
lm_x build # 打包
lm_x upload # 选择 lm_packet（兼容 lm_pack）下的 tar.gz 包并上传到部署服务器
lm_x serve # 在服务器启动 HTTP 部署服务
```

Slint 图形界面采用一级指令菜单，包含启动开发服务、打包、安装依赖、上传部署包、库开发准备等指令，不在界面中提供启动部署服务。运行 `lm_x gui` 时，图形界面会作为独立进程启动，不依赖控制台进程；关闭界面时会停止所有正在执行的任务及其子进程。Windows 下打包页面提供打开按钮，可调用资源管理器定位最新部署包。上传页从运行目录的 `lm_packet` 加载 `.tar.gz` 包，默认选择 `latest` 文件指向的包；服务地址从 `lm_packet/server` 每行读取，可通过“管理服务地址”添加或删除并保存。该文件不存在时默认提供 `http://120.78.156.10:3351/lm_x` 和 `http://192.168.124.53:9527`。Token 可选。每个指令的日志、状态与停止操作都在该指令页面内展示；同一指令同时只能运行一个任务，正在执行时对应菜单项与操作按钮会显示运行标识，不同指令可以同时执行且日志相互独立；日志默认跟随最新输出，可关闭自动跟随后滚动查看历史，滚动到底部会自动恢复跟随。日志中的 HTTP/HTTPS 链接可点击打开浏览器。原有命令行参数和交互菜单不受影响。

## 上传部署包

`lm_x build` 会把构建产物压缩到 `lm_packet` 目录。执行 `lm_x upload` 后会：

1. 默认从 `lm_packet` 目录下的所有 `*.tar.gz` 包中手动选择（不存在该目录时会读取 `lm_pack`）；
2. 传入 `--latest` 时，直接使用 `latest` 指向的最新打包产物；若该包不存在，则提示并继续手动选择；
3. 上传前先检查部署服务器的 `/health`，检查通过后再通过 HTTP 上传。

服务地址可以通过参数指定，也可以在交互提示中输入：

```bash
lm_x upload --server http://192.168.1.10:9527
```

如果服务端配置了 `token`，可以这样传入（也可以使用环境变量 `LM_X_TOKEN`）：

```bash
lm_x upload --server http://192.168.1.10:9527 --token your-token
```

传入 `--latest` 可默认上传 `latest` 指向的最新打包产物（该包不存在时会回退到手动选择）：

```bash
lm_x upload --server http://192.168.1.10:9527 --latest
```

也可以直接指定包名，跳过交互选择：

```bash
lm_x upload --server http://192.168.1.10:9527 --package gysy_26_1209_1530.tar.gz
```

## 启动部署服务

服务默认读取服务器进程目录下的 `lm_x.config.json`。如果该文件不存在，首次启动时会自动创建并使用默认配置：

```json
{
  "port": 9527,
  "token": ""
}
```

- `port`：监听端口，默认 `9527`；
- `token`：可选的上传认证 token，为空时不校验。

然后启动服务：

```bash
lm_x serve
# 或者指定端口 / 配置文件
lm_x serve --port 9527 --config ./lm_x.config.json
```

也可以从 JS 代码中调用：

```js
const { serve } = require('@lm_fe/lm_x')

// 默认读取进程目录下的 lm_x.config.json
await serve()

// 或者显式指定端口和配置文件
await serve(9527, './lm_x.config.json')
```

服务启动后提供以下接口：

- `GET /health`：健康检查，返回 `ok`；
- `POST /upload`：`multipart/form-data`，字段名为 `file`，内容为 `tar.gz` 包。文件名格式为 `包类型_YY_MMDD_HHMM.tar.gz`，第一个下划线前是包类型（只能包含字母和数字），后面是日期时间，例如 `gysy_26_1208_1531.tar.gz`。服务端使用包类型作为解压目录（相对于进程当前目录），并使用上传的完整文件名缓存压缩包。重复上传时会提示用户缓存命中情况；如果包内容与当前部署一致，则提示已部署并跳过解压，否则使用缓存包解压。新包解压前会先清空对应包类型目录中的旧内容，并将原始压缩包以其文件名（仅保留文件名，不保留路径）保存在该目录中（适用于完整部署包，不适用于增量包）。

## 能力
