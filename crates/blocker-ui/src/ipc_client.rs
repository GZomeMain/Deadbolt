use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use eframe::egui;
use shared::pipe::WinPipeStream;
use shared::protocol::{
    read_frame, write_frame, ActivityLogEntry, AdminRequest, AdminResponse, ServiceStatus,
    UnlockChallengeInfo,
};
use shared::schema::{BlockProfile, UnlockMethod};
use shared::PIPE_ADMIN;

#[derive(Debug)]
pub enum IpcCommand {
    Refresh,
    FetchActivityLog(usize),
    StartBlock {
        block_id: String,
        duration_secs: Option<u64>,
    },
    UpsertBlock(BlockProfile),
    DeleteBlock(String),
    ExtendBlock { block_id: String, add_seconds: u64 },
    StartQuickLock {
        duration_secs: u64,
        name: Option<String>,
        domains: Vec<String>,
        block_shorts: Option<bool>,
        block_home_feed: Option<bool>,
        block_pip: bool,
        unlock_method: Option<UnlockMethod>,
        block_taskmgr: Option<bool>,
    },
    RequestUnlockChallenge(String),
    SubmitUnlockChallenge { block_id: String, response: String },
}

#[derive(Debug)]
pub enum IpcEvent {
    Status(Result<ServiceStatus, String>),
    ActivityLog(Result<Vec<ActivityLogEntry>, String>),
    CommandResult(Result<(String, ServiceStatus), String>),
    UnlockChallenge {
        block_id: String,
        result: Result<UnlockChallengeInfo, String>,
    },
    UnlockSubmitted {
        block_id: String,
        result: Result<(String, ServiceStatus), String>,
    },
}

pub struct AdminIpcClient {
    cmd_tx: Sender<IpcCommand>,
    evt_rx: Receiver<IpcEvent>,
}

impl AdminIpcClient {
    pub fn spawn(repaint_ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<IpcCommand>();
        let (evt_tx, evt_rx) = mpsc::channel::<IpcEvent>();

        std::thread::spawn(move || {
            let mut last_poll = std::time::Instant::now() - Duration::from_secs(5);
            loop {
                match cmd_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(cmd) => {
                        let evt = match cmd {
                            IpcCommand::Refresh => {
                                last_poll = std::time::Instant::now();
                                IpcEvent::Status(query_status())
                            }
                            IpcCommand::FetchActivityLog(limit) => {
                                IpcEvent::ActivityLog(fetch_activity_log(limit))
                            }
                            IpcCommand::StartBlock {
                                block_id,
                                duration_secs,
                            } => IpcEvent::CommandResult(send_action(AdminRequest::StartBlock {
                                block_id,
                                duration_secs,
                            })),
                            IpcCommand::UpsertBlock(block) => {
                                IpcEvent::CommandResult(send_action(AdminRequest::UpsertBlock {
                                    block,
                                }))
                            }
                            IpcCommand::DeleteBlock(block_id) => {
                                IpcEvent::CommandResult(send_action(AdminRequest::DeleteBlock {
                                    block_id,
                                }))
                            }
                            IpcCommand::ExtendBlock {
                                block_id,
                                add_seconds,
                            } => IpcEvent::CommandResult(send_action(AdminRequest::ExtendBlock {
                                block_id,
                                add_seconds,
                            })),
                            IpcCommand::StartQuickLock {
                                duration_secs,
                                name,
                                domains,
                                block_shorts,
                                block_home_feed,
                                block_pip,
                                unlock_method,
                                block_taskmgr,
                            } => IpcEvent::CommandResult(send_action(AdminRequest::StartQuickLock {
                                duration_secs,
                                name,
                                domains,
                                block_shorts,
                                block_home_feed,
                                block_pip,
                                unlock_method,
                                block_taskmgr,
                                allow_zero_extend_when_locked: false,
                            })),
                            IpcCommand::RequestUnlockChallenge(block_id) => {
                                let res = request_unlock_challenge(&block_id);
                                IpcEvent::UnlockChallenge {
                                    block_id,
                                    result: res,
                                }
                            }
                            IpcCommand::SubmitUnlockChallenge { block_id, response } => {
                                let res = send_action(AdminRequest::SubmitUnlockChallenge {
                                    block_id: block_id.clone(),
                                    response,
                                });
                                IpcEvent::UnlockSubmitted {
                                    block_id,
                                    result: res,
                                }
                            }
                        };
                        if evt_tx.send(evt).is_err() {
                            break;
                        }
                        repaint_ctx.request_repaint();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if last_poll.elapsed() >= Duration::from_secs(1) {
                            last_poll = std::time::Instant::now();
                            if evt_tx.send(IpcEvent::Status(query_status())).is_err() {
                                break;
                            }
                            repaint_ctx.request_repaint();
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Self { cmd_tx, evt_rx }
    }

    pub fn send(&self, cmd: IpcCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn drain_events(&self) -> Vec<IpcEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.evt_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

fn send_raw(req: &AdminRequest) -> Result<AdminResponse, String> {
    let mut stream = WinPipeStream::connect_client(PIPE_ADMIN)
        .map_err(|e| format!("BlockerSvc offline ({e})"))?;
    write_frame(&mut stream, req).map_err(|e| format!("pipe write failed: {e}"))?;
    read_frame(&mut stream).map_err(|e| format!("pipe read failed: {e}"))
}

fn query_status() -> Result<ServiceStatus, String> {
    match send_raw(&AdminRequest::GetStatus)? {
        AdminResponse::Status { status } | AdminResponse::Ok { status, .. } => Ok(status),
        AdminResponse::UnlockChallenge { .. } | AdminResponse::ActivityLog { .. } => {
            Err("unexpected response".to_string())
        }
        AdminResponse::Error { message } => Err(message),
    }
}

fn fetch_activity_log(limit: usize) -> Result<Vec<ActivityLogEntry>, String> {
    match send_raw(&AdminRequest::GetActivityLog { limit })? {
        AdminResponse::ActivityLog { entries } => Ok(entries),
        AdminResponse::Error { message } => Err(message),
        _ => Err("unexpected response to activity log request".to_string()),
    }
}

fn request_unlock_challenge(block_id: &str) -> Result<UnlockChallengeInfo, String> {
    match send_raw(&AdminRequest::RequestUnlockChallenge {
        block_id: block_id.to_string(),
    })? {
        AdminResponse::UnlockChallenge { challenge, .. } => Ok(challenge),
        AdminResponse::Error { message } => Err(message),
        _ => Err("unexpected response to unlock challenge request".to_string()),
    }
}

fn send_action(req: AdminRequest) -> Result<(String, ServiceStatus), String> {
    match send_raw(&req)? {
        AdminResponse::Ok { message, status } => Ok((message, status)),
        AdminResponse::Status { status } => Ok(("ok".to_string(), status)),
        AdminResponse::UnlockChallenge { .. } | AdminResponse::ActivityLog { .. } => {
            Err("unexpected response".to_string())
        }
        AdminResponse::Error { message } => Err(message),
    }
}
