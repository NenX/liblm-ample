use std::{
  sync::{Arc, Mutex, mpsc},
  thread,
  time::Duration,
};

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
        in property <bool> enabled: true;
        out property <bool> has-focus: focus-scope.has-focus;
        callback clicked;

        min-width: 96px;
        min-height: 38px;
        border-radius: 8px;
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
            font-size: 14px;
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
        in-out property <bool> show-server-manager: false;
        in-out property <bool> deploy-after-build: false;
        in-out property <string> new-server: "";
        in-out property <bool> is-windows: false;
        in-out property <string> latest-package: "";
        in-out property <string> current-dir-name: "";
        in-out property <string> current-dir-path: "";
        in-out property <string> status: "就绪";
        in-out property <[CommandEntry]> commands: [];
        in-out property <string> output: "";
        in-out property <styled-text> styled-output: @markdown("");
        in-out property <bool> follow-output: true;
        callback select-command(int);
        callback run-command(int);
        callback stop-command();
        callback open-link(string);
        callback open-package();
        callback save-server(string);
        callback remove-server(string);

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

                        if root.active-command == 1: HorizontalBox {
                            spacing: 8px;

                            Rectangle {
                                horizontal-stretch: 1;
                                min-width: 0px;
                                background: #faf5ff;
                                border-color: #ddd6fe;
                                border-width: 1px;
                                border-radius: 8px;
                                VerticalBox {
                                    padding: 8px;
                                    spacing: 4px;
                                    Text {
                                        text: "最新部署包";
                                        color: #7c3aed;
                                        font-size: 12px;
                                    }
                                    HorizontalBox {
                                        spacing: 6px;
                                        Text {
                                            text: root.latest-package == "" ? "暂无部署包" : root.latest-package;
                                            color: #312e81;
                                            font-size: 13px;
                                            horizontal-stretch: 1;
                                            overflow: elide;
                                            vertical-alignment: center;
                                        }
                                        if root.is-windows: AppButton {
                                            text: "打开";
                                            primary: true;
                                            enabled: root.latest-package != "";
                                            clicked => { root.open-package(); }
                                        }
                                    }
                                }
                            }

                            Rectangle {
                                horizontal-stretch: 1;
                                min-width: 0px;
                                background: root.deploy-after-build ? #fce7f3 : #faf5ff;
                                border-color: root.deploy-after-build ? #db2777 : #ddd6fe;
                                border-width: root.deploy-after-build ? 2px : 1px;
                                border-radius: 8px;
                                VerticalBox {
                                    padding: 8px;
                                    spacing: 6px;
                                    AppSwitch {
                                        text: "打包后自动部署";
                                        enabled: !root.active-running;
                                        checked <=> root.deploy-after-build;
                                    }
                                    if root.deploy-after-build: HorizontalBox {
                                        spacing: 8px;
                                        AppSelect {
                                            model: root.server-options;
                                            current-value <=> root.server;
                                            placeholder: "选择部署服务（必选）";
                                        }
                                        AppButton {
                                            text: root.show-server-manager ? "关闭管理" : "管理地址";
                                            primary: root.show-server-manager;
                                            clicked => { root.show-server-manager = !root.show-server-manager; }
                                        }
                                    }
                                    if root.deploy-after-build: HorizontalBox {
                                        spacing: 8px;
                                        Text {
                                            text: "Token";
                                            width: 40px;
                                            color: #334155;
                                            font-size: 13px;
                                            vertical-alignment: center;
                                        }
                                        AppLineEdit {
                                            text <=> root.token;
                                            input-type: password;
                                            placeholder-text: "Token（可选）";
                                        }
                                    }
                                    if root.deploy-after-build && root.show-server-manager: Rectangle {
                                        background: #ffffff;
                                        border-color: #a5f3fc;
                                        border-width: 1px;
                                        border-radius: 8px;
                                        VerticalBox {
                                            padding: 6px;
                                            spacing: 4px;
                                            Text {
                                                text: "地址保存在 lm_packet/server（每行一个）";
                                                color: #334155;
                                                font-size: 12px;
                                            }
                                            HorizontalBox {
                                                spacing: 6px;
                                                AppLineEdit {
                                                    min-width: 180px;
                                                    text <=> root.new-server;
                                                    placeholder-text: "http://192.168.1.10:9527";
                                                }
                                                AppButton {
                                                    text: "保存";
                                                    primary: true;
                                                    enabled: root.new-server != "";
                                                    clicked => { root.save-server(root.new-server); }
                                                }
                                                AppButton {
                                                    text: "删除";
                                                    enabled: root.server != "";
                                                    clicked => { root.remove-server(root.server); }
                                                }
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
                            if root.output == "": Text {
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
  let servers = load_server_addresses()?;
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
  ui.set_server_options(string_model(servers.clone()));
  ui.set_server(servers.first().cloned().unwrap_or_default().into());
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

      for (index, command_state) in guard.commands.iter_mut().enumerate() {
        let mut received = String::new();
        if let Some(receiver) = command_state.output_receiver.as_ref() {
          for message in receiver.try_iter() {
            received.push_str(&message);
          }
        }
        if !received.is_empty() {
          command_state.output.push_str(&received);
          if active_index == index {
            active_changed = true;
          }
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
        list_changed = true;
        if guard.active_command == finished.command {
          active_changed = true;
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
        render_active_command(&ui, &guard);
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
        command_state
          .output
          .push_str("收到停止请求，正在结束当前任务\n");
        sync_command_list(&ui, &guard);
        render_active_command(&ui, &guard);
        ui.set_status(format!("正在停止：{title}").into());
      }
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
        Ok(servers) => {
          ui.set_server_options(string_model(servers));
          ui.set_server(address.clone().into());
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
        Ok(servers) => {
          ui.set_server_options(string_model(servers.clone()));
          ui.set_server(servers.first().cloned().unwrap_or_default().into());
          ui.set_status(format!("已删除服务地址：{address}").into());
        }
        Err(error) => {
          ui.set_status(format!("删除服务地址失败：{error}").into());
        }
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
            guard.commands[index]
              .output
              .push_str(&format!("\n{message}\n"));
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
  update_display_output(ui, command_state.output.clone());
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

fn load_server_addresses() -> MyResult<Vec<String>> {
  read_server_addresses(&std::path::Path::new(PACK_DIR).join("server"))
}

fn read_server_addresses(path: &std::path::Path) -> MyResult<Vec<String>> {
  let contents = match std::fs::read_to_string(path) {
    Ok(contents) => contents,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
      return Ok(
        DEFAULT_SERVER_ADDRESSES
          .iter()
          .map(|address| (*address).to_string())
          .collect(),
      );
    }
    Err(error) => return Err(error.into()),
  };

  Ok(parse_server_addresses(&contents))
}

fn parse_server_addresses(contents: &str) -> Vec<String> {
  let mut addresses = Vec::new();
  for address in contents
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
  {
    if !addresses.iter().any(|existing| existing == address) {
      addresses.push(address.to_string());
    }
  }
  addresses
}

fn select_latest_package(packages: &[String], latest: &str) -> String {
  packages
    .iter()
    .find(|package| package.as_str() == latest)
    .cloned()
    .unwrap_or_default()
}

fn save_server_address(address: &str) -> MyResult<Vec<String>> {
  let path = std::path::Path::new(PACK_DIR).join("server");
  save_server_address_to(&path, address)
}

fn save_server_address_to(path: &std::path::Path, address: &str) -> MyResult<Vec<String>> {
  let address = address.trim();
  if address.is_empty() {
    return Err("服务器地址不能为空".into());
  }

  let mut addresses = read_server_addresses(path)?;
  if !addresses.iter().any(|existing| existing == address) {
    addresses.push(address.to_string());
  }
  write_server_addresses(path, &addresses)?;
  Ok(addresses)
}

fn remove_server_address(address: &str) -> MyResult<Vec<String>> {
  let path = std::path::Path::new(PACK_DIR).join("server");
  remove_server_address_from(&path, address)
}

fn remove_server_address_from(path: &std::path::Path, address: &str) -> MyResult<Vec<String>> {
  let address = address.trim();
  if address.is_empty() {
    return Err("请选择要删除的部署服务地址".into());
  }

  let mut addresses = read_server_addresses(path)?;
  let previous_len = addresses.len();
  addresses.retain(|existing| existing != address);
  if addresses.len() == previous_len {
    return Err(format!("未找到要删除的部署服务地址：{address}").into());
  }

  write_server_addresses(path, &addresses)?;
  Ok(addresses)
}

fn write_server_addresses(path: &std::path::Path, addresses: &[String]) -> MyResult<()> {
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent)?;
  }
  let contents = if addresses.is_empty() {
    String::new()
  } else {
    format!("{}\n", addresses.join("\n"))
  };
  std::fs::write(path, contents)?;
  Ok(())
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
  let output = strip_ansi_escape_sequences(output);
  let mut result = String::with_capacity(output.len());
  let mut remaining = output.as_str();

  while let Some((start, prefix)) = ["https://", "http://"]
    .into_iter()
    .filter_map(|prefix| remaining.find(prefix).map(|start| (start, prefix)))
    .min_by_key(|(start, _)| *start)
  {
    result.push_str(&escape_markdown(&remaining[..start]));
    let after_prefix = &remaining[start..];
    let end = after_prefix
      .find(|character: char| {
        character.is_whitespace() || matches!(character, '<' | '>' | '"' | '\'' | '`')
      })
      .unwrap_or(after_prefix.len());
    let mut url_end = end;
    while url_end > prefix.len()
      && matches!(
        after_prefix.as_bytes()[url_end - 1],
        b'.' | b',' | b';' | b'!'
      )
    {
      url_end -= 1;
    }

    if url_end == prefix.len() {
      result.push_str(&escape_markdown(prefix));
      remaining = &after_prefix[prefix.len()..];
      continue;
    }

    result.push('<');
    result.push_str(&after_prefix[..url_end]);
    result.push('>');
    remaining = &after_prefix[url_end..];
  }

  result.push_str(&escape_markdown(remaining));
  result
}

fn strip_ansi_escape_sequences(text: &str) -> String {
  let mut output = String::with_capacity(text.len());
  let mut characters = text.chars().peekable();

  while let Some(character) = characters.next() {
    if character != '\x1b' {
      output.push(character);
      continue;
    }

    match characters.next() {
      Some('[') => {
        for character in characters.by_ref() {
          if ('@'..='~').contains(&character) {
            break;
          }
        }
      }
      Some(']') => {
        while let Some(character) = characters.next() {
          if character == '\x07' {
            break;
          }
          if character == '\x1b' && characters.next_if_eq(&'\\').is_some() {
            break;
          }
        }
      }
      Some('(' | ')') => {
        characters.next();
      }
      Some(_) | None => {}
    }
  }

  output
}

fn update_display_output(ui: &MainWindow, output: String) {
  ui.set_output(output.clone().into());
  match slint::StyledText::from_markdown(&linkify_output(&output)) {
    Ok(styled_output) => ui.set_styled_output(styled_output),
    Err(error) => {
      ui.set_styled_output(slint::StyledText::from_plain_text(&output));
      ui.set_status(format!("日志格式化失败：{error}").into());
    }
  }
}

fn escape_markdown(text: &str) -> String {
  let mut escaped = String::with_capacity(text.len());
  for character in text.chars() {
    match character {
      '&' => escaped.push_str("&amp;"),
      '<' => escaped.push_str("&lt;"),
      '>' => escaped.push_str("&gt;"),
      '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.' | '!'
      | '|' => {
        escaped.push('\\');
        escaped.push(character);
      }
      _ => escaped.push(character),
    }
  }
  escaped
}

#[cfg(test)]
mod tests {
  use super::{
    DEFAULT_SERVER_ADDRESSES, GUI_COMMANDS, GuiCommand, command_for_action, latest_package_name,
    linkify_output, open_package_in_explorer, parse_server_addresses, read_server_addresses,
    remove_server_address_from, save_server_address_to, select_latest_package,
  };
  use crate::client::argment::{SubCmd, UploadArgs};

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
  fn server_addresses_are_trimmed_and_saved_as_lines() {
    assert_eq!(
      parse_server_addresses(" http://first:9527 \n\nhttp://second:9527\nhttp://first:9527\n"),
      ["http://first:9527", "http://second:9527"]
    );

    let unique = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let directory = std::env::temp_dir().join(format!(
      "lm_x_server_options_{}_{}",
      std::process::id(),
      unique
    ));
    let path = directory.join("server");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&path, "http://existing:9527\n").unwrap();

    let saved = save_server_address_to(&path, " https://deploy.example:9527 ").unwrap();
    assert_eq!(
      saved,
      ["http://existing:9527", "https://deploy.example:9527"]
    );
    assert_eq!(
      read_server_addresses(&path).unwrap(),
      ["http://existing:9527", "https://deploy.example:9527"]
    );
    assert_eq!(
      save_server_address_to(&path, "https://deploy.example:9527").unwrap(),
      ["http://existing:9527", "https://deploy.example:9527"]
    );

    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
  }

  #[test]
  fn missing_server_file_uses_defaults_and_deletion_persists() {
    let unique = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let directory = std::env::temp_dir().join(format!(
      "lm_x_server_defaults_{}_{}",
      std::process::id(),
      unique
    ));
    let path = directory.join("server");
    let defaults = DEFAULT_SERVER_ADDRESSES
      .iter()
      .map(|address| (*address).to_string())
      .collect::<Vec<_>>();

    assert_eq!(read_server_addresses(&path).unwrap(), defaults);
    let remaining = remove_server_address_from(&path, DEFAULT_SERVER_ADDRESSES[0]).unwrap();
    assert_eq!(remaining, [DEFAULT_SERVER_ADDRESSES[1]]);
    assert_eq!(read_server_addresses(&path).unwrap(), remaining);

    let remaining = remove_server_address_from(&path, DEFAULT_SERVER_ADDRESSES[1]).unwrap();
    assert!(remaining.is_empty());
    assert!(read_server_addresses(&path).unwrap().is_empty());

    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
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
