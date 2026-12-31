use std::{
  sync::{Arc, Mutex, mpsc},
  thread,
  time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use slint::{Timer, TimerMode};
use tokio::{runtime::Builder, sync::watch};

use crate::{
  client::{
    argment::{SubCmd, UploadArgs},
    handle::do_handle,
  },
  util::{
    LATEST_PACK, MyError, MyResult, PACK_DIR, command_context_thread_init, command_output,
    create_command_context, enter_command_context, remove_command_context, stop_task_commands,
  },
};

const DEFAULT_SERVER_ADDRESSES: [&str; 2] = [
  "http://120.78.156.10:3351/lm_x",
  "http://192.168.124.53:9527",
];

const STOPPED_BY_USER: &str = "用户已停止当前任务";
const UI_CONFIG_FILE: &str = "ui.json";
/// 日志区域最多保留的原始字节数，避免超大日志拖慢解析与界面排版。
const MAX_COMMAND_OUTPUT_BYTES: usize = 96 * 1024;
/// 日志区域最多保留的行数。
const MAX_COMMAND_OUTPUT_LINES: usize = 1200;
const OUTPUT_TRUNCATED_NOTICE: &str = "\x1b[2m… 较早的日志已省略 …\x1b[0m\n";
/// 单次轮询从通道读取的最大字节数，防止突发大量输出阻塞界面事件循环。
const MAX_OUTPUT_BYTES_PER_POLL: usize = 1024 * 1024;
/// 合并小消息后再追加，减少重复裁剪和扫描。
const OUTPUT_FLUSH_BYTES: usize = 32 * 1024;
/// 日志界面的刷新间隔，日志暴涨时自动降频渲染。
const OUTPUT_RENDER_INTERVAL: Duration = Duration::from_millis(200);
/// 检查清屏控制序列时回看的旧日志尾部长度，用于处理跨分块的转义序列。
const CLEAR_SCAN_TAIL_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuiCommand {
  Start,
  Build,
  Install,
  LibDev,
}

const GUI_COMMANDS: [GuiCommand; 4] = [
  GuiCommand::Start,
  GuiCommand::Build,
  GuiCommand::Install,
  GuiCommand::LibDev,
];

impl GuiCommand {
  fn index(self) -> usize {
    GUI_COMMANDS
      .iter()
      .position(|command| *command == self)
      .expect("all GUI commands are listed in GUI_COMMANDS")
  }

  fn from_index(index: usize) -> Option<Self> {
    GUI_COMMANDS.get(index).copied()
  }

  fn action(self) -> &'static str {
    match self {
      GuiCommand::Start => "start",
      GuiCommand::Build => "build",
      GuiCommand::Install => "install",
      GuiCommand::LibDev => "libdev",
    }
  }

  fn title(self) -> &'static str {
    match self {
      GuiCommand::Start => "启动开发服务",
      GuiCommand::Build => "打包",
      GuiCommand::Install => "安装依赖",
      GuiCommand::LibDev => "库开发准备",
    }
  }

  fn description(self) -> &'static str {
    match self {
      GuiCommand::Start => "启动本地开发服务，实时查看开发运行日志。",
      GuiCommand::Build => "打包当前项目，可选择在打包完成后自动部署。",
      GuiCommand::Install => "使用 pnpm 安装项目依赖，并同步静态资源与环境脚本。",
      GuiCommand::LibDev => "准备 liblm 库开发环境，同步工作区配置并初始化依赖。",
    }
  }

  fn action_label(self) -> &'static str {
    match self {
      GuiCommand::Start => "启动开发服务",
      GuiCommand::Build => "开始打包",
      GuiCommand::Install => "安装依赖",
      GuiCommand::LibDev => "开始准备",
    }
  }
}

slint::slint! {
    #[edition = "1.19"]
    import { ScrollView, VerticalBox, HorizontalBox } from "std-widgets.slint";

    struct CommandEntry {
        id: int,
        title: string,
        status: string,
        running: bool,
    }

    component AppButton inherits Rectangle {
        in property <string> text;
        in property <bool> primary: false;
        in property <bool> compact: false;
        in property <bool> enabled: true;
        out property <bool> has-focus: focus-scope.has-focus;
        callback clicked;

        min-width: root.compact ? 68px : 96px;
        height: root.compact ? 26px : 38px;
        border-radius: root.compact ? 6px : 8px;
        border-width: focus-scope.has-focus ? 2px : 1px;
        border-color: focus-scope.has-focus ? #ec4899 : (root.primary ? #7c3aed : #c4b5fd);
        background: !root.enabled ? #e5e7eb : (root.primary ? (pointer-area.pressed ? #5b21b6 : (pointer-area.has-hover ? #6d28d9 : #7c3aed)) : (pointer-area.pressed ? #ddd6fe : (pointer-area.has-hover ? #f5f3ff : #ffffff)));
        accessible-role: button;
        accessible-enabled: root.enabled;
        accessible-label: root.text;
        accessible-action-default => {
            if (root.enabled) {
                root.clicked();
            }
        }
        forward-focus: focus-scope;

        Text {
            text: root.text;
            color: !root.enabled ? #6b7280 : (root.primary ? #ffffff : #4338ca);
            font-size: root.compact ? 12px : 14px;
            horizontal-alignment: center;
            vertical-alignment: center;
            overflow: elide;
            width: parent.width;
            height: parent.height;
        }

        pointer-area := TouchArea {
            enabled: root.enabled;
            mouse-cursor: pointer;
            clicked => { root.clicked(); }
        }

        focus-scope := FocusScope {
            x: 0;
            width: 0;
            enabled: root.enabled;
            key-pressed(event) => {
                if (event.text == Key.Space || event.text == Key.Return) {
                    pointer-area.clicked();
                    return accept;
                }
                return reject;
            }
        }
    }

    component AppSwitch inherits Rectangle {
        in-out property <bool> checked: false;
        in property <bool> enabled: true;
        in property <string> text;

        height: 32px;
        accessible-role: button;
        accessible-enabled: root.enabled;
        accessible-label: root.text;
        accessible-value: root.checked ? "开启" : "关闭";
        accessible-action-default => {
            if (root.enabled) {
                root.checked = !root.checked;
            }
        }

        HorizontalBox {
            spacing: 10px;

            Rectangle {
                width: 44px;
                height: 24px;
                border-radius: 12px;
                background: root.checked ? #7c3aed : #cbd5e1;

                Rectangle {
                    x: root.checked ? 22px : 2px;
                    y: 2px;
                    width: 20px;
                    height: 20px;
                    border-radius: 10px;
                    background: #ffffff;
                }
            }
            Text {
                text: root.text;
                color: root.enabled ? #312e81 : #9ca3af;
                font-size: 14px;
                vertical-alignment: center;
            }
        }

        TouchArea {
            enabled: root.enabled;
            mouse-cursor: pointer;
            clicked => { root.checked = !root.checked; }
        }
    }

    component AppLineEdit inherits Rectangle {
        in-out property <string> text;
        in property <string> placeholder-text;
        in property <InputType> input-type: InputType.text;
        out property <bool> has-focus: input.has-focus;

        horizontal-stretch: 1;
        min-width: 220px;
        min-height: 40px;
        border-radius: 6px;
        border-width: 1px;
        border-color: input.has-focus ? #7c3aed : #c4b5fd;
        background: #ffffff;
        clip: true;
        forward-focus: input;
        accessible-role: text-input;
        accessible-value <=> root.text;
        accessible-placeholder-text: root.placeholder-text;

        input := TextInput {
            x: 12px;
            width: parent.width - 24px;
            height: parent.height;
            accessible-role: none;
            text <=> root.text;
            input-type: root.input-type;
            color: #312e81;
            selection-background-color: #7c3aed;
            selection-foreground-color: #ffffff;
            font-family: "Segoe UI";
            font-size: 14px;
            vertical-alignment: center;
        }

        if root.text == "": Text {
            x: 12px;
            width: parent.width - 24px;
            height: parent.height;
            text: root.placeholder-text;
            color: #94a3b8;
            font-family: "Segoe UI";
            font-size: 14px;
            vertical-alignment: center;
            accessible-role: none;
        }
    }

    component AppSelect inherits VerticalBox {
        in property <[string]> model;
        in property <string> placeholder;
        in-out property <string> current-value;
        in-out property <bool> expanded: false;

        horizontal-stretch: 1;
        spacing: 4px;

        AppButton {
            text: root.expanded
              ? "收起选项"
              : ((root.current-value == "" ? root.placeholder : root.current-value) + "  ▾");
            enabled: root.model.length > 0;
            horizontal-stretch: 1;
            clicked => { root.expanded = !root.expanded; }
        }

        if root.expanded: Rectangle {
            height: min(root.model.length * 40px, 200px);
            background: #ffffff;
            border-color: #c4b5fd;
            border-width: 1px;
            border-radius: 6px;
            ScrollView {
                width: parent.width;
                height: parent.height;
                VerticalBox {
                    width: parent.width;
                    for option in root.model: AppButton {
                        text: option;
                        primary: root.current-value == option;
                        horizontal-stretch: 1;
                        clicked => {
                            root.current-value = option;
                            root.expanded = false;
                        }
                    }
                }
            }
        }
    }

    component CommandNavButton inherits Rectangle {
        in property <CommandEntry> entry;
        in property <bool> selected;
        callback clicked;

        min-height: 56px;
        horizontal-stretch: 1;
        vertical-stretch: 0;
        clip: true;
        border-radius: 8px;
        border-width: 1px;
        border-color: root.selected ? #8b5cf6 : (root.entry.running ? #fb923c : #ddd6fe);
        background: root.selected ? #ede9fe : (area.has-hover ? #f5f3ff : (root.entry.running ? #fff7ed : #ffffff));

        area := TouchArea {
            mouse-cursor: pointer;
            clicked => { root.clicked(); }
        }

        VerticalBox {
            padding-left: 10px;
            padding-right: 10px;
            padding-top: 5px;
            padding-bottom: 5px;
            spacing: 2px;

            HorizontalBox {
                spacing: 6px;
                Text {
                    text: root.entry.title;
                    color: #312e81;
                    font-size: 14px;
                    horizontal-stretch: 1;
                    overflow: elide;
                    vertical-alignment: center;
                }
                if root.entry.running: Text {
                    text: "●";
                    color: #f97316;
                    font-size: 13px;
                    vertical-alignment: center;
                }
            }
            Text {
                text: root.entry.running ? "执行中" : root.entry.status;
                color: root.entry.running ? #c2410c : #6b7280;
                font-size: 12px;
                horizontal-stretch: 1;
                overflow: elide;
            }
        }
    }

    component OutputScrollView inherits ScrollView {
        in-out property <bool> follow-output: true;

        changed content-height => {
            if (root.follow-output) {
                root.content-y = -max(root.content-height - root.visible-height, 0px);
            }
        }
        changed visible-height => {
            if (root.follow-output) {
                root.content-y = -max(root.content-height - root.visible-height, 0px);
            }
        }
        changed follow-output => {
            if (root.follow-output) {
                root.content-y = -max(root.content-height - root.visible-height, 0px);
            }
        }
        scrolled => {
            root.follow-output =
              root.content-y <= -max(root.content-height - root.visible-height, 0px) + 2px;
        }

        @children
    }

    export component MainWindow inherits Window {
        title: "lm_x 客户端";
        preferred-width: 1040px;
        preferred-height: 700px;
        min-width: 760px;
        min-height: 520px;
        background: #f5f3ff;
        default-font-family: "Segoe UI";
        default-font-size: 14px;

        in-out property <int> active-command: 0;
        in-out property <string> active-title: "";
        in-out property <string> active-description: "";
        in-out property <string> active-action-label: "";
        in-out property <bool> active-running: false;
        in-out property <string> active-status: "尚未执行";
        in-out property <string> server: "";
        in-out property <string> token: "";
        in-out property <[string]> server-options: [];
        in-out property <bool> show-build-settings: false;
        in-out property <bool> show-server-manager: false;
        in-out property <bool> deploy-after-build: false;
        in-out property <string> new-server: "";
        in-out property <bool> is-windows: false;
        in-out property <string> latest-package: "";
        in-out property <string> current-dir-name: "";
        in-out property <string> current-dir-path: "";
        in-out property <string> status: "就绪";
        in-out property <[CommandEntry]> commands: [];
        in-out property <bool> has-output: false;
        in-out property <styled-text> styled-output: @markdown("");
        in-out property <bool> follow-output: true;
        callback select-command(int);
        callback run-command(int);
        callback stop-command();
        callback clear-output();
        callback open-link(string);
        callback open-package();
        callback save-server(string);
        callback remove-server(string);
        callback persist-ui-settings();

        changed server => { root.persist-ui-settings(); }
        changed deploy-after-build => { root.persist-ui-settings(); }
        changed follow-output => { root.persist-ui-settings(); }

        VerticalBox {
            padding: 12px;
            spacing: 10px;


            HorizontalBox {
                spacing: 10px;
                vertical-stretch: 1;

                Rectangle {
                    width: 236px;
                    vertical-stretch: 1;
                    background: #ede9fe;
                    border-color: #ddd6fe;
                    border-width: 1px;
                    border-radius: 12px;
                    VerticalBox {
                        padding: 8px;
                        spacing: 8px;
                        Text {
                            text: "指令菜单";
                            font-size: 15px;
                            color: #312e81;
                        }
                        Rectangle {
                            horizontal-stretch: 1;
                            background: #faf5ff;
                            border-color: #ddd6fe;
                            border-width: 1px;
                            border-radius: 8px;
                            VerticalBox {
                                padding-left: 8px;
                                padding-right: 8px;
                                padding-top: 6px;
                                padding-bottom: 6px;
                                spacing: 1px;
                                Text {
                                    text: "当前执行目录";
                                    font-size: 11px;
                                    color: #7c3aed;
                                }
                                Text {
                                    text: root.current-dir-name;
                                    font-size: 13px;
                                    color: #312e81;
                                    horizontal-stretch: 1;
                                    overflow: elide;
                                }
                            }
                            Tooltip {
                                Rectangle {
                                    background: #312e81;
                                    border-radius: 4px;
                                    VerticalBox {
                                        padding: 6px;
                                        Text {
                                            text: root.current-dir-path;
                                            color: #ffffff;
                                            font-size: 12px;
                                        }
                                    }
                                }
                            }
                        }
                        ScrollView {
                            vertical-stretch: 1;
                            VerticalBox {
                                width: parent.width;
                                spacing: 6px;
                                for command in root.commands: CommandNavButton {
                                    entry: command;
                                    selected: root.active-command == command.id;
                                    clicked => { root.select-command(command.id); }
                                }
                            }
                        }
                    }
                }

                Rectangle {
                    horizontal-stretch: 1;
                    vertical-stretch: 1;
                    background: #ffffff;
                    border-color: #ddd6fe;
                    border-width: 1px;
                    border-radius: 12px;
                    VerticalBox {
                        padding: 14px;
                        spacing: 10px;

                        HorizontalBox {
                            spacing: 10px;
                            VerticalBox {
                                horizontal-stretch: 1;
                                spacing: 3px;
                                Text {
                                    text: root.active-title;
                                    font-size: 20px;
                                    color: #312e81;
                                    overflow: elide;
                                }
                                Text {
                                    text: root.active-description;
                                    color: #6b7280;
                                    font-size: 13px;
                                    wrap: word-wrap;
                                }
                            }
                            if root.active-running: Rectangle {
                                min-width: 100px;
                                height: 32px;
                                border-radius: 16px;
                                background: #ffedd5;
                                border-color: #fdba74;
                                border-width: 1px;
                                Text {
                                    text: "● 执行中";
                                    color: #c2410c;
                                    font-size: 13px;
                                    width: parent.width;
                                    height: parent.height;
                                    horizontal-alignment: center;
                                    vertical-alignment: center;
                                }
                            }
                        }

                        if root.active-command == 1: Rectangle {
                            background: #faf5ff;
                            border-color: #ddd6fe;
                            border-width: 1px;
                            border-radius: 10px;

                            VerticalBox {
                                padding: 10px;
                                spacing: 10px;

                                HorizontalBox {
                                    spacing: 8px;

                                    AppButton {
                                        text: root.show-build-settings ? "收起设置" : "打包设置";
                                        primary: root.show-build-settings;
                                        compact: true;
                                        cross-axis-self-alignment: center;
                                        clicked => {
                                            root.show-build-settings = !root.show-build-settings;
                                            if (!root.show-build-settings) {
                                                root.show-server-manager = false;
                                            }
                                        }
                                    }

                                    VerticalBox {
                                        horizontal-stretch: 1;
                                        spacing: 2px;
                                        Text {
                                            text: root.latest-package == "" ? "暂无部署包，请先执行打包" : root.latest-package;
                                            color: root.latest-package == "" ? #94a3b8 : #312e81;
                                            font-size: 13px;
                                            overflow: elide;
                                        }
                                        Text {
                                            text: root.deploy-after-build
                                                ? ("打包后自动部署：" + (root.server == "" ? "未选择部署服务" : root.server))
                                                : "仅打包，不自动部署";
                                            color: root.deploy-after-build ? #be185d : #6b7280;
                                            font-size: 11px;
                                            overflow: elide;
                                        }
                                    }

                                    if root.is-windows: AppButton {
                                        text: "打开";
                                        enabled: root.latest-package != "";
                                        clicked => { root.open-package(); }
                                    }
                                }

                                if root.show-build-settings: VerticalBox {
                                    spacing: 10px;

                                    Rectangle {
                                        height: 1px;
                                        background: #ede9fe;
                                    }

                                    HorizontalBox {
                                        spacing: 10px;
                                        AppSwitch {
                                            text: "打包完成后自动部署";
                                            enabled: !root.active-running;
                                            checked <=> root.deploy-after-build;
                                        }
                                        Rectangle {
                                            horizontal-stretch: 1;
                                        }
                                        Text {
                                            text: root.deploy-after-build ? "打包并部署" : "仅打包";
                                            color: root.deploy-after-build ? #be185d : #6b7280;
                                            font-size: 12px;
                                            vertical-alignment: center;
                                        }
                                    }

                                    if root.deploy-after-build: VerticalBox {
                                        spacing: 8px;

                                        HorizontalBox {
                                            spacing: 8px;
                                            Text {
                                                text: "部署服务";
                                                width: 64px;
                                                color: #334155;
                                                font-size: 13px;
                                                vertical-alignment: center;
                                            }
                                            AppSelect {
                                                model: root.server-options;
                                                current-value <=> root.server;
                                                placeholder: "选择部署服务（必选）";
                                            }
                                            AppButton {
                                                text: "管理地址";
                                                clicked => { root.show-server-manager = true; }
                                            }
                                        }

                                    }
                                }
                            }
                        }
                        HorizontalBox {
                            spacing: 8px;
                            AppButton {
                                text: root.active-running ? "● 执行中..." : root.active-action-label;
                                primary: true;
                                enabled: !root.active-running
                                  && (root.active-command != 1 || !root.deploy-after-build || root.server != "");
                                clicked => { root.run-command(root.active-command); }
                            }
                            AppButton {
                                text: "停止当前指令";
                                primary: false;
                                enabled: root.active-running;
                                clicked => { root.stop-command(); }
                            }
                            AppButton {
                                text: "清空日志";
                                primary: false;
                                enabled: root.has-output;
                                clicked => { root.clear-output(); }
                            }
                            Rectangle {
                                horizontal-stretch: 1;
                            }
                            AppButton {
                                text: root.follow-output ? "自动跟随：开" : "自动跟随：关";
                                primary: root.follow-output;
                                clicked => {
                                    root.follow-output = !root.follow-output;
                                }
                            }
                        }

                        HorizontalBox {
                            spacing: 6px;
                            Text {
                                text: "状态：";
                                color: #6b7280;
                                font-size: 12px;
                            }
                            Text {
                                text: root.active-status;
                                color: #312e81;
                                font-size: 12px;
                                horizontal-stretch: 1;
                                overflow: elide;
                            }
                        }

                        Rectangle {
                            vertical-stretch: 1;
                            background: #0b0f14;
                            border-color: #334155;
                            border-width: 1px;
                            border-radius: 10px;
                            OutputScrollView {
                                vertical-stretch: 1;
                                follow-output <=> root.follow-output;
                                mouse-drag-pan-enabled: true;
                                VerticalBox {
                                    width: parent.width;
                                    StyledText {
                                        text: root.styled-output;
                                        width: parent.width;
                                        vertical-alignment: top;
                                        default-color: #d1d5db;
                                        link-color: #60a5fa;
                                        default-font-family: "Consolas";
                                        default-font-size: 14px;
                                        link-clicked(link) => { root.open-link(link); }
                                    }
                                }
                            }
                            if root.has-output == false: Text {
                                text: "当前指令暂无日志，点击上方按钮开始执行。";
                                color: #9ca3af;
                                horizontal-alignment: center;
                                vertical-alignment: center;
                                wrap: word-wrap;
                                width: parent.width - 40px;
                            }
                        }
                    }
                }
            }
        }
        if root.show-server-manager: Rectangle {
            x: 0;
            y: 0;
            width: root.width;
            height: root.height;
            z: 100;
            background: #0f172a99;

            TouchArea {
                mouse-cursor: default;
                clicked => { root.show-server-manager = false; }
            }

            dialog := Rectangle {
                x: (root.width - self.width) / 2;
                y: (root.height - self.height) / 2;
                width: min(root.width - 80px, 680px);
                height: min(root.height - 80px, 520px);
                background: #ffffff;
                border-color: #c4b5fd;
                border-width: 1px;
                border-radius: 12px;
                drop-shadow-blur: 18px;
                drop-shadow-color: #00000055;
                drop-shadow-offset-y: 6px;

                dialog-blocker := TouchArea {
                    mouse-cursor: default;
                }

                VerticalBox {
                    padding: 16px;
                    spacing: 12px;

                    HorizontalBox {
                        spacing: 8px;
                        Text {
                            text: "部署服务地址管理";
                            color: #312e81;
                            font-size: 17px;
                            horizontal-stretch: 1;
                            vertical-alignment: center;
                        }
                        Text {
                            text: "保存在 lm_packet/ui.json";
                            color: #6b7280;
                            font-size: 11px;
                            vertical-alignment: center;
                        }
                        AppButton {
                            text: "关闭";
                            compact: true;
                            cross-axis-self-alignment: center;
                            clicked => { root.show-server-manager = false; }
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: #ede9fe;
                    }

                    Rectangle {
                        vertical-stretch: 1;
                        background: #faf5ff;
                        border-color: #ede9fe;
                        border-width: 1px;
                        border-radius: 8px;

                        if root.server-options.length > 0: ScrollView {
                            width: parent.width;
                            height: parent.height;
                            VerticalBox {
                                width: parent.width;
                                padding: 8px;
                                spacing: 6px;

                                for option in root.server-options: HorizontalBox {
                                    spacing: 6px;
                                    AppButton {
                                        text: (root.server == option ? "✓ " : "") + option;
                                        primary: root.server == option;
                                        horizontal-stretch: 1;
                                        clicked => { root.server = option; }
                                    }
                                    AppButton {
                                        text: "删除";
                                        clicked => { root.remove-server(option); }
                                    }
                                }
                            }
                        }
                        if root.server-options.length == 0: Text {
                            text: "暂无已保存的部署服务地址";
                            color: #94a3b8;
                            font-size: 13px;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                        }
                    }

                    HorizontalBox {
                        spacing: 8px;
                        AppLineEdit {
                            text <=> root.new-server;
                            placeholder-text: "新增地址，如 http://192.168.1.10:9527";
                        }
                        AppButton {
                            text: "保存地址";
                            primary: true;
                            enabled: root.new-server != "";
                            clicked => { root.save-server(root.new-server); }
                        }
                    }
                }
            }
        }
    }
}
struct CommandState {
  status: String,
  output: String,
  running: bool,
  output_receiver: Option<mpsc::Receiver<String>>,
  cancel: Option<watch::Sender<bool>>,
}

impl Default for CommandState {
  fn default() -> Self {
    Self {
      status: "尚未执行".to_string(),
      output: String::new(),
      running: false,
      output_receiver: None,
      cancel: None,
    }
  }
}

struct UiState {
  active_command: GuiCommand,
  commands: Vec<CommandState>,
}

impl UiState {
  fn new() -> Self {
    Self {
      active_command: GuiCommand::Start,
      commands: GUI_COMMANDS
        .iter()
        .map(|_| CommandState::default())
        .collect(),
    }
  }

  fn active_state(&self) -> &CommandState {
    &self.commands[self.active_command.index()]
  }
}

struct CommandFinished {
  command: GuiCommand,
  status: String,
  refresh_packages: bool,
}

pub fn run() -> MyResult<()> {
  let (_, selected_package) = load_deployment_packages()?;
  let ui_config = load_ui_config()?;
  let ui = MainWindow::new().map_err(|error| MyError::Msg(error.to_string()))?;
  let current_dir = std::env::current_dir()?;
  let current_dir_path = current_dir.display().to_string();
  let current_dir_name = current_dir
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_else(|| current_dir_path.clone());
  ui.set_current_dir_name(current_dir_name.into());
  ui.set_current_dir_path(current_dir_path.into());
  ui.set_latest_package(selected_package.into());
  ui.set_is_windows(cfg!(windows));
  ui.set_server_options(string_model(ui_config.server_options));
  ui.set_server(ui_config.server.into());
  ui.set_deploy_after_build(ui_config.deploy_after_build);
  ui.set_follow_output(ui_config.follow_output);
  let state = Arc::new(Mutex::new(UiState::new()));
  let task_threads = Arc::new(Mutex::new(Vec::<thread::JoinHandle<()>>::new()));
  let (finished_sender, finished_receiver) = mpsc::channel::<CommandFinished>();
  {
    let guard = state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    sync_command_list(&ui, &guard);
    render_active_command(&ui, &guard);
  }

  let mut pending_output_render = false;
  let mut last_output_render: Option<Instant> = None;
  let timer = Timer::default();
  timer.start(TimerMode::Repeated, Duration::from_millis(100), {
    let ui_weak = ui.as_weak();
    let state = state.clone();
    let task_threads = task_threads.clone();
    move || {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let mut guard = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let active_index = guard.active_command.index();
      let mut list_changed = false;
      let mut active_changed = false;
      let mut active_finished = false;

      for (index, command_state) in guard.commands.iter_mut().enumerate() {
        let mut received = String::new();
        let mut consumed_bytes = 0usize;
        if let Some(receiver) = command_state.output_receiver.as_ref() {
          while consumed_bytes < MAX_OUTPUT_BYTES_PER_POLL {
            match receiver.try_recv() {
              Ok(message) => {
                consumed_bytes += message.len();
                received.push_str(&message);
                if received.len() >= OUTPUT_FLUSH_BYTES {
                  append_command_output(&mut command_state.output, &received);
                  received.clear();
                }
              }
              Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
            }
          }
        }
        if !received.is_empty() {
          append_command_output(&mut command_state.output, &received);
        }
        if consumed_bytes > 0 && active_index == index {
          active_changed = true;
        }
      }

      let mut latest_status = None;
      for finished in finished_receiver.try_iter() {
        let refresh = if finished.refresh_packages {
          Some(load_deployment_packages())
        } else {
          None
        };
        let mut status = finished.status;
        if let Some(Err(error)) = &refresh {
          status = format!("{status}；部署包列表刷新失败：{error}");
        }
        if let Some(Ok((_, selected_package))) = refresh {
          ui.set_latest_package(selected_package.into());
        }
        let index = finished.command.index();
        let command_state = &mut guard.commands[index];
        command_state.running = false;
        command_state.cancel = None;
        command_state.output_receiver = None;
        command_state.status = status.clone();
        command_state.output.push_str(&format!("\n{status}\n"));
        trim_command_output(&mut command_state.output);
        list_changed = true;
        if guard.active_command == finished.command {
          active_changed = true;
          active_finished = true;
        }
        latest_status = Some(status);
      }

      if list_changed {
        sync_command_list(&ui, &guard);
        if let Some(status) = latest_status {
          ui.set_status(status.into());
        }
      }
      if active_changed {
        pending_output_render = true;
      }
      let render_due =
        last_output_render.map_or(true, |last| last.elapsed() >= OUTPUT_RENDER_INTERVAL);
      if pending_output_render && (active_finished || render_due) {
        render_active_command(&ui, &guard);
        pending_output_render = false;
        last_output_render = Some(Instant::now());
      }

      let finished_threads = {
        let mut threads = task_threads
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut finished = Vec::new();
        let mut index = 0;
        while index < threads.len() {
          if threads[index].is_finished() {
            finished.push(threads.swap_remove(index));
          } else {
            index += 1;
          }
        }
        finished
      };
      for thread in finished_threads {
        if thread.join().is_err() {
          eprintln!("GUI任务线程异常退出");
        }
      }
    }
  });

  ui.on_select_command({
    let ui_weak = ui.as_weak();
    let state = state.clone();
    move |index| {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let Ok(index) = usize::try_from(index) else {
        return;
      };
      let Some(command) = GuiCommand::from_index(index) else {
        return;
      };
      let mut guard = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      guard.active_command = command;
      render_active_command(&ui, &guard);
    }
  });

  ui.on_run_command({
    let ui_weak = ui.as_weak();
    let state = state.clone();
    let task_threads = task_threads.clone();
    let finished_sender = finished_sender.clone();
    move |index| {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let Ok(index) = usize::try_from(index) else {
        return;
      };
      let Some(command) = GuiCommand::from_index(index) else {
        return;
      };
      {
        let guard = state
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.commands[command.index()].running {
          ui.set_status(format!("{} 正在执行中，请等待完成或先停止。", command.title()).into());
          return;
        }
      }
      let (sub_command, deployment) = match command_for_action(
        command.action(),
        &ui.get_server(),
        &ui.get_token(),
        ui.get_deploy_after_build(),
      ) {
        Ok(command) => command,
        Err(message) => {
          ui.set_status(message.into());
          return;
        }
      };

      let (output_sender, output_receiver) = mpsc::channel();
      let context_id = create_command_context(Some(output_sender));
      let (cancel_sender, mut cancel_receiver) = watch::channel(false);
      let title = command.title();
      {
        let mut guard = state
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        let command_state = &mut guard.commands[command.index()];
        command_state.status = "执行中".to_string();
        command_state.running = true;
        command_state.output = format!("开始执行：{title}\n");
        command_state.output_receiver = Some(output_receiver);
        command_state.cancel = Some(cancel_sender);
        guard.active_command = command;
      }

      ui.set_follow_output(true);
      if command == GuiCommand::Build {
        ui.set_show_build_settings(false);
        ui.set_show_server_manager(false);
      }
      {
        let guard = state
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        sync_command_list(&ui, &guard);
        render_active_command(&ui, &guard);
      }
      ui.set_status(format!("执行中：{title}").into());

      let finished_sender = finished_sender.clone();
      let spawn_result = thread::Builder::new()
        .name(format!("lm_x-task-{}", command.action()))
        .spawn(move || {
          let _context_guard = enter_command_context(context_id);
          let result = Builder::new_multi_thread()
            .on_thread_start(command_context_thread_init(context_id))
            .enable_all()
            .build()
            .map_err(MyError::from)
            .and_then(|runtime| {
              runtime.block_on(async {
                let task = run_gui_action(&sub_command, deployment);
                tokio::pin!(task);
                tokio::select! {
                  result = &mut task => result,
                  changed = cancel_receiver.changed() => {
                    if changed.is_err() || !*cancel_receiver.borrow() {
                      return Err(MyError::Msg("停止信号异常关闭".to_string()));
                    }
                    stop_task_commands(context_id).await?;
                    Err(MyError::Msg(STOPPED_BY_USER.to_string()))
                  }
                }
              })
            });
          remove_command_context(context_id);
          let status = match result {
            Ok(()) => "已完成".to_string(),
            Err(error) if error.to_string() == STOPPED_BY_USER => "已停止".to_string(),
            Err(error) => format!("执行失败：{error}"),
          };
          let refresh_packages = command == GuiCommand::Build;
          let _ = finished_sender.send(CommandFinished {
            command,
            status,
            refresh_packages,
          });
        });

      match spawn_result {
        Ok(task_thread) => task_threads
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .push(task_thread),
        Err(error) => {
          remove_command_context(context_id);
          let mut guard = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
          let command_state = &mut guard.commands[command.index()];
          let status = format!("无法启动任务线程：{error}");
          command_state.running = false;
          command_state.cancel = None;
          command_state.output_receiver = None;
          command_state.status = status.clone();
          command_state.output.push_str(&format!("\n{status}\n"));
          trim_command_output(&mut command_state.output);
          sync_command_list(&ui, &guard);
          render_active_command(&ui, &guard);
          ui.set_status(status.into());
        }
      }
    }
  });

  ui.on_stop_command({
    let ui_weak = ui.as_weak();
    let state = state.clone();
    move || {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let mut guard = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let command = guard.active_command;
      let index = command.index();
      let title = command.title();
      let command_state = &mut guard.commands[index];
      if command_state.running
        && let Some(cancel) = command_state.cancel.as_ref()
        && cancel.send(true).is_ok()
      {
        command_state.status = "正在停止…".to_string();
        append_command_output(
          &mut command_state.output,
          "收到停止请求，正在结束当前任务\n",
        );
        sync_command_list(&ui, &guard);
        render_active_command(&ui, &guard);
        ui.set_status(format!("正在停止：{title}").into());
      }
    }
  });

  ui.on_clear_output({
    let ui_weak = ui.as_weak();
    let state = state.clone();
    move || {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let mut guard = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      let command = guard.active_command;
      let command_state = &mut guard.commands[command.index()];
      command_state.output.clear();
      if let Some(receiver) = command_state.output_receiver.as_ref() {
        while receiver.try_recv().is_ok() {}
      }
      render_active_command(&ui, &guard);
    }
  });
  ui.on_save_server({
    let ui_weak = ui.as_weak();
    move |address| {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let address = address.to_string().trim().to_string();
      match save_server_address(&address) {
        Ok(config) => {
          ui.set_server_options(string_model(config.server_options));
          ui.set_server(config.server.into());
          ui.set_new_server("".into());
          ui.set_show_server_manager(false);
          ui.set_status(format!("已保存服务地址：{address}").into());
        }
        Err(error) => {
          ui.set_status(format!("保存服务地址失败：{error}").into());
        }
      }
    }
  });

  ui.on_remove_server({
    let ui_weak = ui.as_weak();
    move |address| {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let address = address.to_string();
      match remove_server_address(&address) {
        Ok(config) => {
          ui.set_server_options(string_model(config.server_options));
          ui.set_server(config.server.into());
          ui.set_status(format!("已删除服务地址：{address}").into());
        }
        Err(error) => {
          ui.set_status(format!("删除服务地址失败：{error}").into());
        }
      }
    }
  });

  ui.on_persist_ui_settings({
    let ui_weak = ui.as_weak();
    move || {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      if let Err(error) = persist_ui_preferences(&ui) {
        ui.set_status(format!("保存界面设置失败：{error}").into());
      }
    }
  });

  ui.on_open_link({
    let ui_weak = ui.as_weak();
    let state = state.clone();
    move |link| {
      let link = link.to_string();
      if !link.starts_with("http://") && !link.starts_with("https://") {
        if let Some(ui) = ui_weak.upgrade() {
          ui.set_status("仅支持打开 http:// 或 https:// 链接。".into());
        }
        return;
      }

      let worker_ui_weak = ui_weak.clone();
      let worker_state = state.clone();
      if let Err(error) = thread::Builder::new()
        .name("lm_x-open-link".to_string())
        .spawn(move || {
          let message = match webbrowser::open(&link) {
            Ok(()) => format!("已在浏览器中打开：{link}"),
            Err(error) => format!("打开链接失败：{error}"),
          };
          if let Err(error) = worker_ui_weak.upgrade_in_event_loop(move |ui| {
            ui.set_status(message.clone().into());
            let mut guard = worker_state
              .lock()
              .unwrap_or_else(std::sync::PoisonError::into_inner);
            let index = guard.active_command.index();
            append_command_output(&mut guard.commands[index].output, &format!("\n{message}\n"));
            render_active_command(&ui, &guard);
          }) {
            eprintln!("更新 Slint 界面状态失败：{error}");
          }
        })
        && let Some(ui) = ui_weak.upgrade()
      {
        ui.set_status(format!("无法启动浏览器线程：{error}").into());
      }
    }
  });

  ui.on_open_package({
    let ui_weak = ui.as_weak();
    move || {
      let Some(ui) = ui_weak.upgrade() else {
        return;
      };
      let package = ui.get_latest_package().to_string();
      match open_package_in_explorer(&package) {
        Ok(()) => ui.set_status(format!("已在资源管理器中打开部署包：{package}").into()),
        Err(error) => ui.set_status(format!("打开部署包失败：{error}").into()),
      }
    }
  });

  let result = ui.run().map_err(|error| MyError::Msg(error.to_string()));
  timer.stop();
  {
    let guard = state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    for command_state in &guard.commands {
      if let Some(cancel) = command_state.cancel.as_ref() {
        let _ = cancel.send(true);
      }
    }
  }
  let task_threads = std::mem::take(
    &mut *task_threads
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner),
  );
  for task_thread in task_threads {
    if task_thread.join().is_err() {
      eprintln!("GUI任务线程异常退出");
    }
  }
  result?;
  Ok(())
}

fn sync_command_list(ui: &MainWindow, state: &UiState) {
  let entries = GUI_COMMANDS
    .iter()
    .enumerate()
    .map(|(index, command)| {
      let command_state = &state.commands[index];
      CommandEntry {
        id: index as i32,
        title: command.title().into(),
        status: command_state.status.clone().into(),
        running: command_state.running,
      }
    })
    .collect::<Vec<_>>();
  ui.set_commands(slint::ModelRc::new(slint::VecModel::from(entries)));
}

fn render_active_command(ui: &MainWindow, state: &UiState) {
  let command = state.active_command;
  let command_state = state.active_state();
  ui.set_active_command(command.index() as i32);
  ui.set_active_title(command.title().into());
  ui.set_active_description(command.description().into());
  ui.set_active_action_label(command.action_label().into());
  ui.set_active_running(command_state.running);
  ui.set_active_status(command_state.status.clone().into());
  update_display_output(ui, &command_state.output);
}

fn string_model(values: Vec<String>) -> slint::ModelRc<slint::SharedString> {
  let values = values
    .into_iter()
    .map(slint::SharedString::from)
    .collect::<Vec<_>>();
  slint::ModelRc::new(slint::VecModel::from(values))
}

fn load_deployment_packages() -> MyResult<(Vec<String>, String)> {
  let directory = std::path::Path::new(PACK_DIR);
  let entries = match std::fs::read_dir(directory) {
    Ok(entries) => entries,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
      return Ok((Vec::new(), String::new()));
    }
    Err(error) => return Err(error.into()),
  };

  let mut packages = Vec::new();
  for entry in entries {
    let entry = entry?;
    if entry.file_type()?.is_file() {
      let name = entry.file_name().to_string_lossy().into_owned();
      if name.ends_with(".tar.gz") {
        packages.push(name);
      }
    }
  }
  packages.sort();

  let latest = match std::fs::read_to_string(directory.join(LATEST_PACK)) {
    Ok(latest) => latest.trim().to_string(),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
    Err(error) => return Err(error.into()),
  };
  let selected = select_latest_package(&packages, &latest);

  Ok((packages, selected))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct UiConfig {
  #[serde(default)]
  deploy_after_build: bool,
  #[serde(default)]
  server: String,
  #[serde(default = "default_server_options")]
  server_options: Vec<String>,
  #[serde(default = "default_true")]
  follow_output: bool,
  #[serde(flatten)]
  extra: Map<String, Value>,
}

impl Default for UiConfig {
  fn default() -> Self {
    Self {
      deploy_after_build: false,
      server: String::new(),
      server_options: default_server_options(),
      follow_output: true,
      extra: Map::new(),
    }
  }
}

impl UiConfig {
  fn normalize(mut self) -> Self {
    self.server = self.server.trim().to_string();
    self.server_options = normalize_server_addresses(self.server_options);
    if !self
      .server_options
      .iter()
      .any(|address| address == &self.server)
    {
      self.server = self.server_options.first().cloned().unwrap_or_default();
    }
    self
  }
}

fn default_true() -> bool {
  true
}

fn default_server_options() -> Vec<String> {
  DEFAULT_SERVER_ADDRESSES
    .iter()
    .map(|address| (*address).to_string())
    .collect()
}

fn ui_config_path() -> std::path::PathBuf {
  std::path::Path::new(PACK_DIR).join(UI_CONFIG_FILE)
}

fn load_ui_config() -> MyResult<UiConfig> {
  load_ui_config_from(&ui_config_path())
}

fn load_ui_config_from(path: &std::path::Path) -> MyResult<UiConfig> {
  let contents = match std::fs::read_to_string(path) {
    Ok(contents) => contents,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
      return Ok(UiConfig::default().normalize());
    }
    Err(error) => return Err(error.into()),
  };
  if contents.trim().is_empty() {
    return Ok(UiConfig::default().normalize());
  }

  let config: UiConfig = serde_json::from_str(&contents)?;
  Ok(config.normalize())
}

fn write_ui_config_to(path: &std::path::Path, config: &UiConfig) -> MyResult<()> {
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent)?;
  }
  let contents = serde_json::to_string_pretty(config)?;
  std::fs::write(path, format!("{contents}\n"))?;
  Ok(())
}

fn parse_server_addresses(contents: &str) -> Vec<String> {
  normalize_server_addresses(contents.lines().map(str::to_string))
}

fn normalize_server_addresses<I>(addresses: I) -> Vec<String>
where
  I: IntoIterator<Item = String>,
{
  let mut normalized = Vec::new();
  for address in addresses {
    let address = address.trim();
    if !address.is_empty() && !normalized.iter().any(|existing| existing == address) {
      normalized.push(address.to_string());
    }
  }
  normalized
}

fn select_latest_package(packages: &[String], latest: &str) -> String {
  packages
    .iter()
    .find(|package| package.as_str() == latest)
    .cloned()
    .unwrap_or_default()
}

fn save_server_address(address: &str) -> MyResult<UiConfig> {
  save_server_address_to(&ui_config_path(), address)
}

fn save_server_address_to(path: &std::path::Path, address: &str) -> MyResult<UiConfig> {
  let address = address.trim();
  if address.is_empty() {
    return Err("服务器地址不能为空".into());
  }

  let mut config = load_ui_config_from(path)?;
  if !config
    .server_options
    .iter()
    .any(|existing| existing == address)
  {
    config.server_options.push(address.to_string());
  }
  config.server = address.to_string();
  write_ui_config_to(path, &config)?;
  Ok(config)
}

fn remove_server_address(address: &str) -> MyResult<UiConfig> {
  remove_server_address_from(&ui_config_path(), address)
}

fn remove_server_address_from(path: &std::path::Path, address: &str) -> MyResult<UiConfig> {
  let address = address.trim();
  if address.is_empty() {
    return Err("请选择要删除的部署服务地址".into());
  }

  let mut config = load_ui_config_from(path)?;
  let previous_len = config.server_options.len();
  config.server_options.retain(|existing| existing != address);
  if config.server_options.len() == previous_len {
    return Err(format!("未找到要删除的部署服务地址：{address}").into());
  }
  if config.server == address {
    config.server = config.server_options.first().cloned().unwrap_or_default();
  }

  write_ui_config_to(path, &config)?;
  Ok(config)
}

fn persist_ui_preferences(ui: &MainWindow) -> MyResult<()> {
  let path = ui_config_path();
  let mut config = load_ui_config_from(&path)?;
  config.deploy_after_build = ui.get_deploy_after_build();
  config.follow_output = ui.get_follow_output();
  config.server = ui.get_server().trim().to_string();
  config = config.normalize();
  write_ui_config_to(&path, &config)
}

fn command_for_action(
  action: &str,
  server: &str,
  token: &str,
  deploy_after_build: bool,
) -> Result<(SubCmd, Option<UploadArgs>), String> {
  match action {
    "start" => Ok((SubCmd::Start, None)),
    "build" => {
      let deployment = if deploy_after_build {
        let server = server.trim().trim_end_matches('/');
        if server.is_empty() {
          return Err("请选择打包后要部署到的服务地址。".to_string());
        }
        Some(UploadArgs {
          server: Some(server.to_string()),
          token: (!token.trim().is_empty()).then(|| token.trim().to_string()),
          package: None,
          latest: false,
        })
      } else {
        None
      };
      Ok((SubCmd::Build, deployment))
    }
    "install" => Ok((SubCmd::Install, None)),
    "libdev" => Ok((SubCmd::LibDev, None)),
    _ => Err("不支持的指令。".to_string()),
  }
}

async fn run_gui_action(command: &SubCmd, deployment: Option<UploadArgs>) -> MyResult<()> {
  do_handle(command).await?;
  if let Some(mut upload_args) = deployment {
    let latest =
      tokio::fs::read_to_string(std::path::Path::new(PACK_DIR).join(LATEST_PACK)).await?;
    let package = latest_package_name(&latest)?;
    upload_args.package = Some(package);
    command_output("打包完成，开始部署最新构建产物");
    do_handle(&SubCmd::Upload(upload_args)).await?;
  }
  Ok(())
}

fn latest_package_name(latest: &str) -> MyResult<String> {
  let latest = latest.trim();
  let package = std::path::Path::new(latest)
    .file_name()
    .and_then(|name| name.to_str())
    .filter(|name| *name == latest && name.ends_with(".tar.gz"))
    .ok_or_else(|| MyError::Msg("打包完成，但 latest 未指向有效的部署包文件。".to_string()))?;
  Ok(package.to_string())
}

fn open_package_in_explorer(package: &str) -> MyResult<()> {
  let package = package.trim();
  if package.is_empty() {
    return Err("暂无可打开的部署包，请先执行打包。".into());
  }
  #[cfg(windows)]
  {
    let path = std::env::current_dir()?.join(PACK_DIR).join(package);
    if !path.is_file() {
      return Err(format!("未找到部署包：{}", path.display()).into());
    }
    std::process::Command::new("explorer")
      .arg("/select,")
      .arg(&path)
      .spawn()?;
    Ok(())
  }
  #[cfg(not(windows))]
  {
    let _ = package;
    Err("仅 Windows 支持调用 explorer 打开部署包".into())
  }
}

fn linkify_output(output: &str) -> String {
  super::ansi::ansi_to_markdown(output)
}

fn append_command_output(output: &mut String, incoming: &str) {
  if incoming.is_empty() {
    return;
  }
  let old_len = output.len();
  let mut scan_from = old_len.saturating_sub(CLEAR_SCAN_TAIL_BYTES);
  while !output.is_char_boundary(scan_from) {
    scan_from += 1;
  }
  let tail_has_escape = output[scan_from..]
    .as_bytes()
    .iter()
    .rev()
    .take(64)
    .any(|byte| *byte == 0x1b);
  let incoming_has_control = incoming
    .as_bytes()
    .iter()
    .any(|byte| matches!(*byte, 0x1b | 0x0c));
  output.push_str(incoming);
  if tail_has_escape || incoming_has_control {
    let tail = &output[scan_from..];
    let remaining = super::ansi::strip_before_last_clear(tail);
    if remaining.len() != tail.len() {
      let remaining_len = remaining.len();
      let remaining_start = output.len() - remaining_len;
      output.drain(..remaining_start);
    }
  }
  trim_command_output(output);
}

fn trim_command_output(output: &mut String) {
  if output.len() <= MAX_COMMAND_OUTPUT_BYTES
    && output.bytes().filter(|byte| *byte == b'\n').count() <= MAX_COMMAND_OUTPUT_LINES
  {
    return;
  }

  let mut trim_start = 0usize;
  let mut newline_count = 0usize;
  for (index, byte) in output.bytes().enumerate().rev() {
    if byte == b'\n' {
      newline_count += 1;
      if newline_count > MAX_COMMAND_OUTPUT_LINES {
        trim_start = index + 1;
        break;
      }
    }
  }

  if output.len().saturating_sub(trim_start) > MAX_COMMAND_OUTPUT_BYTES {
    let mut start = output.len() - MAX_COMMAND_OUTPUT_BYTES;
    while !output.is_char_boundary(start) {
      start += 1;
    }
    if let Some(offset) = output[start..].find('\n') {
      start += offset + 1;
    } else if let Some(offset) = output[start..].find('\x1b') {
      start += offset;
    }
    trim_start = trim_start.max(start);
  }

  if trim_start == 0 {
    return;
  }
  if trim_start >= output.len() {
    output.clear();
  } else {
    output.drain(..trim_start);
  }
  if !output.starts_with(OUTPUT_TRUNCATED_NOTICE) {
    output.insert_str(0, OUTPUT_TRUNCATED_NOTICE);
  }
}

fn update_display_output(ui: &MainWindow, output: &str) {
  ui.set_has_output(!output.is_empty());
  let markdown = linkify_output(output);
  match slint::StyledText::from_markdown(&markdown) {
    Ok(styled_output) => ui.set_styled_output(styled_output),
    Err(error) => {
      let plain_output = super::ansi::ansi_to_plain_text(output);
      ui.set_styled_output(slint::StyledText::from_plain_text(&plain_output));
      ui.set_status(format!("日志格式化失败：{error}").into());
    }
  }
}
#[cfg(test)]
mod tests {
  use super::{
    DEFAULT_SERVER_ADDRESSES, GUI_COMMANDS, GuiCommand, UiConfig, append_command_output,
    command_for_action, latest_package_name, linkify_output, load_ui_config_from,
    open_package_in_explorer, parse_server_addresses, remove_server_address_from,
    save_server_address_to, select_latest_package, write_ui_config_to,
  };
  use crate::client::argment::{SubCmd, UploadArgs};
  use serde_json::Map;

  #[test]
  fn gui_commands_include_libdev_without_serve() {
    let actions = GUI_COMMANDS
      .iter()
      .map(|command| command.action())
      .collect::<Vec<_>>();
    assert!(actions.contains(&"libdev"));
    assert!(!actions.contains(&"upload"));
    assert!(!actions.contains(&"doctor"));
    assert!(!actions.contains(&"doctor_rm"));
    assert!(!actions.contains(&"serve"));
    assert_eq!(GUI_COMMANDS.len(), 4);
    for (index, command) in GUI_COMMANDS.iter().enumerate() {
      assert_eq!(GuiCommand::from_index(index), Some(*command));
      assert_eq!(command.index(), index);
    }
  }

  #[test]
  fn libdev_action_is_supported_and_serve_is_removed() {
    let (command, deployment) = command_for_action("libdev", "", "", false).unwrap();
    assert!(matches!(command, SubCmd::LibDev));
    assert!(deployment.is_none());
    assert!(command_for_action("serve", "", "", false).is_err());
    assert!(command_for_action("doctor", "", "", false).is_err());
    assert!(command_for_action("doctor_rm", "", "", false).is_err());
  }

  #[test]
  fn opening_missing_package_returns_error() {
    assert!(open_package_in_explorer("  ").is_err());
    assert!(open_package_in_explorer("not-exist-lm-x-package.tar.gz").is_err());
  }

  #[test]
  fn build_action_configures_optional_deployment_without_interactive_prompts() {
    let (command, deployment) =
      command_for_action("build", " http://localhost:9527/ ", " secret ", true).unwrap();

    assert!(matches!(command, SubCmd::Build));
    assert!(matches!(
      deployment,
      Some(UploadArgs {
        server: Some(server),
        token: Some(token),
        package: None,
        latest: false,
      }) if server == "http://localhost:9527" && token == "secret"
    ));
    assert!(command_for_action("build", "", "", true).is_err());
    assert!(command_for_action("unknown", "", "", false).is_err());
    let (command, deployment) = command_for_action("build", "", "", false).unwrap();
    assert!(matches!(command, SubCmd::Build));
    assert!(deployment.is_none());
  }

  #[test]
  fn latest_package_name_must_be_a_tar_gz_basename() {
    assert_eq!(
      latest_package_name(" app_26_1229.tar.gz \n").unwrap(),
      "app_26_1229.tar.gz"
    );
    assert!(latest_package_name("").is_err());
    assert!(latest_package_name("../outside.tar.gz").is_err());
    assert!(latest_package_name("not-a-package.zip").is_err());
  }

  #[test]
  fn deployment_package_defaults_to_the_latest_filename() {
    let packages = vec!["older.tar.gz".to_string(), "newer.tar.gz".to_string()];

    assert_eq!(
      select_latest_package(&packages, "newer.tar.gz"),
      "newer.tar.gz"
    );
    assert!(select_latest_package(&packages, "missing.tar.gz").is_empty());
  }

  #[test]
  fn server_addresses_are_trimmed_and_saved_in_ui_json() {
    assert_eq!(
      parse_server_addresses(" http://first:9527 \n\nhttp://second:9527\nhttp://first:9527\n"),
      ["http://first:9527", "http://second:9527"]
    );

    let unique = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let directory =
      std::env::temp_dir().join(format!("lm_x_ui_config_{}_{}", std::process::id(), unique));
    let path = directory.join("ui.json");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
      &path,
      r#"{"deploy_after_build":true,"follow_output":false,"window_theme":"light","server_options":["http://existing:9527"]}"#,
    )
    .unwrap();

    let saved = save_server_address_to(&path, " https://deploy.example:9527 ").unwrap();
    assert_eq!(
      saved.server_options,
      ["http://existing:9527", "https://deploy.example:9527"]
    );
    assert_eq!(saved.server, "https://deploy.example:9527");
    let stored: serde_json::Value =
      serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored["deploy_after_build"], true);
    assert_eq!(stored["follow_output"], false);
    assert_eq!(stored["window_theme"], "light");
    assert_eq!(
      stored["server_options"],
      serde_json::json!(["http://existing:9527", "https://deploy.example:9527"])
    );

    let loaded = load_ui_config_from(&path).unwrap();
    assert_eq!(
      loaded.server_options,
      ["http://existing:9527", "https://deploy.example:9527"]
    );
    assert_eq!(loaded.server, "https://deploy.example:9527");
    assert!(loaded.deploy_after_build);
    assert!(!loaded.follow_output);
    assert_eq!(loaded.extra["window_theme"], "light");

    let saved = save_server_address_to(&path, "https://deploy.example:9527").unwrap();
    assert_eq!(
      saved.server_options,
      ["http://existing:9527", "https://deploy.example:9527"]
    );

    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
  }

  #[test]
  fn missing_ui_config_uses_defaults_and_deletion_persists() {
    let unique = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let directory = std::env::temp_dir().join(format!(
      "lm_x_ui_defaults_{}_{}",
      std::process::id(),
      unique
    ));
    let path = directory.join("ui.json");
    let defaults = DEFAULT_SERVER_ADDRESSES
      .iter()
      .map(|address| (*address).to_string())
      .collect::<Vec<_>>();

    let loaded = load_ui_config_from(&path).unwrap();
    assert_eq!(loaded.server_options, defaults);
    assert_eq!(loaded.server, DEFAULT_SERVER_ADDRESSES[0]);
    assert!(!loaded.deploy_after_build);
    assert!(loaded.follow_output);

    let config = remove_server_address_from(&path, DEFAULT_SERVER_ADDRESSES[0]).unwrap();
    assert_eq!(config.server_options, [DEFAULT_SERVER_ADDRESSES[1]]);
    assert_eq!(config.server, DEFAULT_SERVER_ADDRESSES[1]);
    assert_eq!(
      load_ui_config_from(&path).unwrap().server_options,
      config.server_options
    );

    let config = remove_server_address_from(&path, DEFAULT_SERVER_ADDRESSES[1]).unwrap();
    assert!(config.server_options.is_empty());
    assert!(config.server.is_empty());
    assert!(
      load_ui_config_from(&path)
        .unwrap()
        .server_options
        .is_empty()
    );
    assert!(
      serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&path).unwrap())
        .unwrap()
        .get("server_options")
        .is_some()
    );

    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
  }

  #[test]
  fn empty_ui_config_uses_defaults_and_write_round_trips() {
    let unique = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let directory =
      std::env::temp_dir().join(format!("lm_x_ui_empty_{}_{}", std::process::id(), unique));
    let path = directory.join("ui.json");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&path, "").unwrap();

    let loaded = load_ui_config_from(&path).unwrap();
    assert_eq!(loaded.server_options.len(), DEFAULT_SERVER_ADDRESSES.len());
    assert_eq!(loaded.server, DEFAULT_SERVER_ADDRESSES[0]);

    let config = UiConfig {
      deploy_after_build: true,
      server: "http://custom:9527".to_string(),
      server_options: vec!["http://custom:9527".to_string()],
      follow_output: false,
      extra: Map::new(),
    };
    write_ui_config_to(&path, &config).unwrap();
    let loaded = load_ui_config_from(&path).unwrap();
    assert!(loaded.deploy_after_build);
    assert!(!loaded.follow_output);
    assert_eq!(loaded.server, "http://custom:9527");

    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
  }

  #[test]
  fn output_is_trimmed_to_recent_lines_and_valid_utf8() {
    let mut output = String::new();
    for index in 0..3000 {
      append_command_output(&mut output, &format!("日志行 {index}：中文内容\n"));
    }
    assert!(output.starts_with(super::OUTPUT_TRUNCATED_NOTICE));
    assert!(output.len() <= super::MAX_COMMAND_OUTPUT_BYTES + 1024);
    assert!(output.contains("日志行 2999：中文内容"));
    assert!(
      output.bytes().filter(|byte| *byte == b'\n').count() <= super::MAX_COMMAND_OUTPUT_LINES + 2
    );
    assert!(std::str::from_utf8(output.as_bytes()).is_ok());
  }

  #[test]
  fn streamed_clear_sequences_clear_existing_output() {
    let mut output = "old line\n".to_string();
    append_command_output(&mut output, "\x1b[");
    assert_eq!(output, "old line\n\x1b[");
    append_command_output(&mut output, "2Jnew line");
    assert_eq!(output, "new line");
    append_command_output(&mut output, " continued");
    assert_eq!(output, "new line continued");

    append_command_output(&mut output, "\x1bcreset");
    assert_eq!(output, "reset");
    append_command_output(&mut output, "\x1b[2J");
    assert!(output.is_empty());
  }

  #[test]
  fn output_links_are_clickable_and_other_markup_is_escaped() {
    let markdown = linkify_output("Visit https://example.com/page. <script>alert(1)</script>");
    assert_eq!(
      markdown,
      "Visit <https://example.com/page>\\. &lt;script&gt;alert\\(1\\)&lt;/script&gt;"
    );
    assert!(
      slint::StyledText::from_markdown(&markdown).is_ok(),
      "generated clickable-link markup should parse"
    );
    assert_eq!(
      linkify_output("javascript://example.com"),
      "javascript://example\\.com"
    );
    assert_eq!(
      linkify_output("http://example.com and https://example.org"),
      "<http://example.com> and <https://example.org>"
    );

    let terminal_link = "\u{1b}[36m<http://192.168.14:8080/ \u{1b}[39m>";
    let styled = slint::StyledText::from_markdown(&linkify_output(terminal_link)).unwrap();
    let styled_debug = format!("{styled:?}");
    assert!(
      styled_debug.contains("links: [(") && styled_debug.contains("http://192.168.14:8080/"),
      "terminal-colored URL should remain a styled link"
    );
  }
}
