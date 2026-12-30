use std::{
  cell::Cell,
  collections::HashMap,
  ffi::OsStr,
  io,
  process::{ExitStatus, Output},
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
    mpsc,
  },
};

use tokio::{
  io::{AsyncReadExt, BufReader},
  process::{Child, Command},
  task::JoinHandle,
};

use crate::util::MyResult;

static COMMAND_OUTPUT: OnceLock<Mutex<Option<mpsc::Sender<String>>>> = OnceLock::new();
static GLOBAL_ACTIVE_PROCESSES: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
static COMMAND_CONTEXTS: OnceLock<Mutex<HashMap<u64, Arc<CommandContext>>>> = OnceLock::new();
static NEXT_COMMAND_CONTEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

thread_local! {
  static CURRENT_COMMAND_CONTEXT: Cell<Option<u64>> = const { Cell::new(None) };
}

struct CommandContext {
  output: Option<mpsc::Sender<String>>,
  active_processes: Mutex<Vec<u32>>,
}

pub struct CommandContextGuard {
  previous: Option<u64>,
}

impl Drop for CommandContextGuard {
  fn drop(&mut self) {
    set_current_command_context(self.previous);
  }
}

pub struct CommandChild {
  child: Child,
  process_id: Option<u32>,
  context: Option<Arc<CommandContext>>,
  output_tasks: Vec<JoinHandle<io::Result<()>>>,
}

impl CommandChild {
  pub async fn wait(&mut self) -> io::Result<ExitStatus> {
    let status = self.child.wait().await?;
    clear_active_process(self.context.as_ref(), self.process_id);
    self.process_id = None;
    for task in self.output_tasks.drain(..) {
      task
        .await
        .map_err(|error| io::Error::other(format!("等待命令输出读取失败: {error}")))??;
    }
    Ok(status)
  }
}

impl Drop for CommandChild {
  fn drop(&mut self) {
    if self.child.try_wait().ok().flatten().is_some() {
      clear_active_process(self.context.as_ref(), self.process_id);
    }
  }
}

pub fn create_command_context(output: Option<mpsc::Sender<String>>) -> u64 {
  let id = NEXT_COMMAND_CONTEXT_ID.fetch_add(1, Ordering::Relaxed);
  COMMAND_CONTEXTS
    .get_or_init(|| Mutex::new(HashMap::new()))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .insert(
      id,
      Arc::new(CommandContext {
        output,
        active_processes: Mutex::new(Vec::new()),
      }),
    );
  id
}

pub fn remove_command_context(context_id: u64) {
  COMMAND_CONTEXTS
    .get_or_init(|| Mutex::new(HashMap::new()))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .remove(&context_id);
}

pub fn command_context_thread_init(context_id: u64) -> impl Fn() + Send + Sync + 'static {
  move || set_current_command_context(Some(context_id))
}

pub fn set_current_command_context(context_id: Option<u64>) {
  CURRENT_COMMAND_CONTEXT.with(|current| current.set(context_id));
}

pub fn enter_command_context(context_id: u64) -> CommandContextGuard {
  let previous = CURRENT_COMMAND_CONTEXT.with(|current| current.replace(Some(context_id)));
  CommandContextGuard { previous }
}

fn current_command_context() -> Option<Arc<CommandContext>> {
  let context_id = CURRENT_COMMAND_CONTEXT.with(Cell::get)?;
  COMMAND_CONTEXTS
    .get_or_init(|| Mutex::new(HashMap::new()))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(&context_id)
    .cloned()
}

fn current_output_sender() -> Option<mpsc::Sender<String>> {
  if CURRENT_COMMAND_CONTEXT.with(Cell::get).is_some() {
    return current_command_context().and_then(|context| context.output.clone());
  }
  COMMAND_OUTPUT
    .get_or_init(|| Mutex::new(None))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone()
}

fn register_active_process(context: Option<&Arc<CommandContext>>, process_id: u32) {
  match context {
    Some(context) => context
      .active_processes
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(process_id),
    None => GLOBAL_ACTIVE_PROCESSES
      .get_or_init(|| Mutex::new(Vec::new()))
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(process_id),
  }
}

fn clear_active_process(context: Option<&Arc<CommandContext>>, process_id: Option<u32>) {
  let Some(process_id) = process_id else {
    return;
  };
  match context {
    Some(context) => {
      context
        .active_processes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|active| *active != process_id);
    }
    None => {
      GLOBAL_ACTIVE_PROCESSES
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|active| *active != process_id);
    }
  }
}

pub fn set_command_output(sender: Option<mpsc::Sender<String>>) {
  *COMMAND_OUTPUT
    .get_or_init(|| Mutex::new(None))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = sender;
}

pub fn command_output(message: impl Into<String>) {
  let message = message.into();
  let message = if message.ends_with('\n') {
    message
  } else {
    format!("{message}\n")
  };
  if let Some(sender) = current_output_sender() {
    if sender.send(message.clone()).is_err() {
      print!("{message}");
    }
  } else {
    print!("{message}");
  }
}

async fn kill_process(process_id: u32) -> MyResult<()> {
  #[cfg(windows)]
  let status = {
    let mut command = Command::new("taskkill");
    hide_gui_command_window(&mut command);
    command
      .args(["/PID", &process_id.to_string(), "/T", "/F"])
      .stdout(std::process::Stdio::null())
      .stderr(std::process::Stdio::null())
      .status()
      .await?
  };

  #[cfg(unix)]
  let status = Command::new("kill")
    .args(["-TERM", &format!("-{process_id}")])
    .status()
    .await?;

  if !status.success() {
    return Err(
      format!(
        "无法停止进程树（PID {process_id}，退出码 {:?}）",
        status.code()
      )
      .into(),
    );
  }
  Ok(())
}

async fn stop_processes(context: Option<&Arc<CommandContext>>) -> MyResult<()> {
  let process_ids = match context {
    Some(context) => context
      .active_processes
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone(),
    None => GLOBAL_ACTIVE_PROCESSES
      .get_or_init(|| Mutex::new(Vec::new()))
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone(),
  };

  let mut first_error = None;
  for process_id in process_ids {
    match kill_process(process_id).await {
      Ok(()) => clear_active_process(context, Some(process_id)),
      Err(error) => {
        if first_error.is_none() {
          first_error = Some(error);
        }
      }
    }
  }
  match first_error {
    Some(error) => Err(error),
    None => Ok(()),
  }
}

pub async fn stop_active_command() -> MyResult<()> {
  let context = current_command_context();
  stop_processes(context.as_ref()).await
}

pub async fn stop_task_commands(context_id: u64) -> MyResult<()> {
  let context = COMMAND_CONTEXTS
    .get_or_init(|| Mutex::new(HashMap::new()))
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .get(&context_id)
    .cloned();
  match context {
    Some(context) => stop_processes(Some(&context)).await,
    None => Ok(()),
  }
}
pub fn platform_cmd<S: AsRef<OsStr>>(cmd: S) -> Command {
  if cfg!(target_os = "windows") {
    let mut c = Command::new("cmd");
    c.arg("/C").arg(cmd);
    #[cfg(windows)]
    hide_gui_command_window(&mut c);
    c
  } else {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    #[cfg(unix)]
    {
      use std::os::unix::process::CommandExt;
      c.as_std_mut().process_group(0);
    }
    c
  }
}

#[cfg(windows)]
fn hide_gui_command_window(command: &mut Command) {
  if CURRENT_COMMAND_CONTEXT.with(Cell::get).is_some() {
    use std::os::windows::process::CommandExt;
    command.as_std_mut().creation_flags(CREATE_NO_WINDOW);
  }
}

pub async fn run_command(cmd_str: &str) -> MyResult<String> {
  let output = platform_cmd(cmd_str).output().await?;

  process_command_output(output)
}
pub fn process_command_output(output: Output) -> MyResult<String> {
  if output.status.success() {
    let out = output.stdout;
    let output_str = String::from_utf8_lossy(&out);
    Ok(output_str.to_string())
  } else {
    let out = output.stderr;
    let output_str = String::from_utf8_lossy(&out);
    Err(output_str.to_string().into())
  }
}
pub async fn run_command_spawn(cmd_str: &str) -> io::Result<CommandChild> {
  let c = platform_cmd(cmd_str);
  spawn_command(config_cmd_io(c))
}

pub async fn run_command_spawn_envs(
  cmd_str: &str,
  vars: impl IntoIterator<Item = (String, String)>,
) -> io::Result<CommandChild> {
  let c = platform_cmd(cmd_str);
  let mut command = config_cmd_io(c);
  command.envs(vars);
  spawn_command(command)
}

fn spawn_command(mut command: Command) -> io::Result<CommandChild> {
  let context = current_command_context();
  let output_sender = current_output_sender();
  if output_sender.is_some() {
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.env("FORCE_COLOR", "1");
    command.env("CLICOLOR_FORCE", "1");
  }
  let mut child = command.spawn()?;
  let process_id = child.id();
  if let Some(process_id) = process_id {
    register_active_process(context.as_ref(), process_id);
  }

  let mut output_tasks = Vec::new();
  if let Some(sender) = output_sender {
    if let Some(stdout) = child.stdout.take() {
      output_tasks.push(spawn_output_reader(stdout, sender.clone(), "stdout"));
    }
    if let Some(stderr) = child.stderr.take() {
      output_tasks.push(spawn_output_reader(stderr, sender, "stderr"));
    }
  }

  Ok(CommandChild {
    child,
    process_id,
    context,
    output_tasks,
  })
}
fn spawn_output_reader<R>(
  stream: R,
  sender: mpsc::Sender<String>,
  prefix: &'static str,
) -> JoinHandle<io::Result<()>>
where
  R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
  tokio::spawn(async move {
    let mut reader = BufReader::new(stream);
    let mut chunk = [0; 4096];
    let mut pending = Vec::new();
    if sender.send(format!("[{prefix}]\n")).is_err() {
      return Ok(());
    }
    loop {
      let bytes_read = reader.read(&mut chunk).await?;
      if bytes_read == 0 {
        let output = decode_output(&mut pending, &[], true);
        if !output.is_empty() {
          let _ = sender.send(output);
        }
        break;
      }
      let output = decode_output(&mut pending, &chunk[..bytes_read], false);
      if !output.is_empty() && sender.send(output).is_err() {
        break;
      }
    }
    Ok(())
  })
}

fn decode_output(pending: &mut Vec<u8>, chunk: &[u8], eof: bool) -> String {
  pending.extend_from_slice(chunk);
  match std::str::from_utf8(pending) {
    Ok(output) => {
      let output = output.to_string();
      pending.clear();
      output
    }
    Err(error) => {
      let valid_up_to = error.valid_up_to();
      let output = std::str::from_utf8(&pending[..valid_up_to])
        .unwrap()
        .to_string();
      pending.drain(..valid_up_to);
      if error.error_len().is_some() || eof {
        let invalid = String::from_utf8_lossy(pending).into_owned();
        pending.clear();
        format!("{output}{invalid}")
      } else {
        output
      }
    }
  }
}

fn config_cmd_io(mut cmd: Command) -> Command {
  cmd
    .stdin(std::process::Stdio::piped())
    // napi 在 linux 下 child process stdout inherit 有问题
    // .stdout(std::process::Stdio::inherit())
    // .stderr(std::process::Stdio::inherit());
    .stdout(std::io::stdout())
    .stderr(std::io::stderr());

  cmd
}

#[tokio::test]
async fn aa() {
  let a = run_command("pnpm --version").await;
  println!("aa{:?}", a)
}

#[cfg(test)]
mod tests {
  use super::{
    command_output, create_command_context, enter_command_context, remove_command_context,
    run_command_spawn, set_command_output, spawn_output_reader, stop_active_command,
    stop_task_commands,
  };
  use std::{sync::mpsc, time::Duration};
  use tokio::io::AsyncWriteExt;

  #[tokio::test]
  async fn output_reader_streams_chunks_without_waiting_for_newlines() {
    let (writer, reader) = tokio::io::duplex(128);
    let (sender, receiver) = mpsc::channel();
    let reader_task = spawn_output_reader(reader, sender, "stdout");
    let mut writer = writer;

    writer.write_all(b"partial output").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
      loop {
        if receiver
          .try_iter()
          .any(|message| message == "partial output")
        {
          break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
      }
    })
    .await
    .expect("partial output should be delivered without a newline");

    writer.write_all(b"\nnext line").await.unwrap();
    drop(writer);
    reader_task.await.unwrap().unwrap();
    assert!(
      receiver.try_iter().any(|message| message == "\nnext line"),
      "the reader should deliver the remaining output, including the final partial line"
    );
  }

  #[tokio::test]
  async fn gui_captures_process_output_and_stops_long_running_commands() {
    let (sender, receiver) = mpsc::channel();
    set_command_output(Some(sender));

    let mut echo = run_command_spawn("echo gui-captured").await.unwrap();
    assert!(echo.wait().await.unwrap().success());
    assert!(
      receiver
        .try_iter()
        .any(|line| line.contains("gui-captured")),
      "GUI output sink should receive child process output"
    );

    let command = if cfg!(windows) {
      "ping -n 30 127.0.0.1 > NUL"
    } else {
      "sleep 30"
    };
    let long_running = run_command_spawn(command).await.unwrap();
    drop(long_running);
    stop_active_command().await.unwrap();
    set_command_output(None);
  }

  #[tokio::test]
  async fn task_contexts_route_output_and_stop_independently() {
    let (first_sender, first_receiver) = mpsc::channel();
    let (second_sender, second_receiver) = mpsc::channel();
    let first_context = create_command_context(Some(first_sender));
    let second_context = create_command_context(Some(second_sender));

    {
      let _guard = enter_command_context(first_context);
      command_output("first-context-message");
      let mut echo = run_command_spawn("echo first-context-output")
        .await
        .unwrap();
      assert!(echo.wait().await.unwrap().success());
    }
    {
      let _guard = enter_command_context(second_context);
      command_output("second-context-message");
      let mut echo = run_command_spawn("echo second-context-output")
        .await
        .unwrap();
      assert!(echo.wait().await.unwrap().success());
    }

    let first_messages = first_receiver.try_iter().collect::<Vec<_>>().join("");
    let second_messages = second_receiver.try_iter().collect::<Vec<_>>().join("");
    assert!(first_messages.contains("first-context-message"));
    assert!(first_messages.contains("first-context-output"));
    assert!(!first_messages.contains("second-context"));
    assert!(second_messages.contains("second-context-message"));
    assert!(second_messages.contains("second-context-output"));
    assert!(!second_messages.contains("first-context"));

    let command = if cfg!(windows) {
      "ping -n 30 127.0.0.1 > NUL"
    } else {
      "sleep 30"
    };
    let first_long = {
      let _guard = enter_command_context(first_context);
      run_command_spawn(command).await.unwrap()
    };
    let second_long = {
      let _guard = enter_command_context(second_context);
      run_command_spawn(command).await.unwrap()
    };
    stop_task_commands(first_context).await.unwrap();
    stop_task_commands(second_context).await.unwrap();
    drop(first_long);
    drop(second_long);
    remove_command_context(first_context);
    remove_command_context(second_context);
  }
}
