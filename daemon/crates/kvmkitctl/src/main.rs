//! `kvmkitctl` — root administrative CLI for `kvmkitd`.
//!
//! Live HID, switch, media, snapshot, USB reconnect, and status commands travel exclusively
//! over the local Unix IPC socket (`/run/kvmkit/control.sock`). `kvmkitctl` never opens
//! `/dev/hidgN` directly. Credential management (`kvmkitctl auth`) edits root-owned
//! `/persist/kvmkit/auth.json` atomically so it works even while `kvmkitd` is stopped, and
//! notifies a running `kvmkitd` over IPC when reachable.

mod auth_cmd;
mod client;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine;
use clap::{Parser, Subcommand};
use kvmkit_core::ipc_protocol::{IpcPayload, IpcRequest, IpcResponse};
use kvmkit_core::protocol::{MediaStatus, SwitchState, SystemStatus};
use zeroize::{Zeroize, Zeroizing};

use crate::auth_cmd::{AuthSubcommand, DEFAULT_AUTH_FILE, run_auth_command};
use crate::client::{DEFAULT_SOCKET_PATH, send_request};

/// Hard maximum text size accepted by `kvmkitctl type` (16 KiB).
const MAX_TYPE_TEXT_BYTES: usize = 16 * 1024;
/// Default inter-key delay in milliseconds for `kvmkitctl type`.
const DEFAULT_TYPE_DELAY_MS: u64 = 20;
/// Inter-key delay in milliseconds for `kvmkitctl type --slow`.
const SLOW_TYPE_DELAY_MS: u64 = 100;

#[derive(Debug, Parser)]
#[command(
    name = "kvmkitctl",
    version,
    about = "Local administrative CLI for kvmkitd"
)]
struct Cli {
    /// Path to kvmkitd's local Unix control socket.
    #[arg(
        long,
        env = "KVMKIT_IPC_SOCKET",
        default_value = DEFAULT_SOCKET_PATH,
        global = true
    )]
    socket: PathBuf,

    /// Path to root-owned auth.json used by `kvmkitctl auth`.
    #[arg(
        long,
        env = "KVMKIT_AUTH_FILE",
        default_value = DEFAULT_AUTH_FILE,
        global = true
    )]
    auth_file: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Display operational status from kvmkitd.
    Status {
        /// Output raw JSON status snapshot.
        #[arg(long)]
        json: bool,
    },
    /// Switch the downstream KVM switch to a 1-indexed port.
    Switch {
        /// 1-indexed downstream switch port number.
        #[arg(value_parser = clap::value_parser!(u8).range(1..))]
        port: u8,
    },
    /// Type US-ANSI ASCII text from a file or stdin into the target host (max 16 KiB; never accepts argv text).
    Type {
        /// Use slower inter-key pacing (100 ms per keystroke).
        #[arg(long, conflicts_with = "delay_ms")]
        slow: bool,
        /// Explicit inter-key delay in milliseconds.
        #[arg(long, value_parser = clap::value_parser!(u64).range(0..=10_000))]
        delay_ms: Option<u64>,
        /// Input file path, or '-' to read from stdin (defaults to stdin).
        #[arg(long, value_name = "PATH|-")]
        file: Option<String>,
    },
    /// Hold a key down on the target host for a bounded duration (for BIOS/UEFI POST).
    Hold {
        /// DOM KeyboardEvent.code key name (for example F2, Delete, Escape).
        key: String,
        /// Hold duration in seconds (1..=120).
        #[arg(
            long,
            default_value_t = 30,
            value_parser = clap::value_parser!(u64).range(1..=120)
        )]
        duration: u64,
    },
    /// Cancel any currently active paste, key-hold, or switch job.
    Cancel,
    /// Release all held keyboard keys and mouse buttons immediately.
    Release,
    /// Capture a PNG snapshot of the current HDMI frame.
    Snapshot {
        /// Write PNG bytes to a file path instead of stdout.
        #[arg(short = 'o', long = "output", value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Manage read-only virtual USB mass-storage media images.
    Media {
        #[command(subcommand)]
        command: MediaCommand,
    },
    /// Manage the emulated USB gadget connection.
    Usb {
        #[command(subcommand)]
        command: UsbCommand,
    },
    /// Manage local credentials (password, TOTP, API tokens, and active sessions).
    Auth {
        #[command(subcommand)]
        command: AuthSubcommand,
    },
}

#[derive(Debug, Subcommand)]
enum MediaCommand {
    /// List available media images and attachment state.
    List,
    /// Attach a read-only image by filename.
    Attach {
        /// Flat image filename (for example installer.iso).
        name: String,
    },
    /// Detach the currently attached image and restore pure HID mode.
    Detach,
}

#[derive(Debug, Subcommand)]
enum UsbCommand {
    /// Perform a soft USB gadget UDC disconnect/reconnect cycle.
    Reconnect,
}

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    dispatch(cli).await
}

async fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Status { json } => {
            let resp = send_request(&cli.socket, &IpcRequest::Status).await?;
            let payload = expect_ok_payload(resp)?;
            match payload {
                Some(IpcPayload::SystemStatus(status)) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&status)?);
                    } else {
                        print_system_status(&status);
                    }
                    Ok(())
                }
                other => bail!("unexpected payload for status: {other:?}"),
            }
        }
        Command::Switch { port } => {
            let resp = send_request(&cli.socket, &IpcRequest::Switch { port }).await?;
            match resp {
                IpcResponse::Ok { message, data } => {
                    if let Some(IpcPayload::SwitchState(state)) = data {
                        print_switch_state(&state);
                    } else if let Some(msg) = message {
                        println!("{msg}");
                    } else {
                        println!("Switch request sent for port {port}.");
                    }
                    Ok(())
                }
                IpcResponse::Error { code, message } => bail!("{code}: {message}"),
            }
        }
        Command::Type {
            slow,
            delay_ms,
            file,
        } => {
            let delay = if slow {
                SLOW_TYPE_DELAY_MS
            } else {
                delay_ms.unwrap_or(DEFAULT_TYPE_DELAY_MS)
            };
            let mut text = read_type_input(file.as_deref())?;
            let mut req = IpcRequest::TypeText {
                text: std::mem::take(&mut *text),
                delay_ms: delay,
            };
            drop(text);
            let resp = send_request(&cli.socket, &req).await;
            if let IpcRequest::TypeText { ref mut text, .. } = req {
                text.zeroize();
            }
            let msg = expect_ok_message(resp?)?;
            println!(
                "{}",
                msg.unwrap_or_else(|| "Type job accepted.".to_string())
            );
            Ok(())
        }
        Command::Hold { key, duration } => {
            let resp = send_request(
                &cli.socket,
                &IpcRequest::HoldKey {
                    key: key.clone(),
                    duration_secs: duration,
                },
            )
            .await?;
            let msg = expect_ok_message(resp)?;
            println!(
                "{}",
                msg.unwrap_or_else(|| format!("Holding {key} for {duration}s."))
            );
            Ok(())
        }
        Command::Cancel => {
            let resp = send_request(&cli.socket, &IpcRequest::CancelJob).await?;
            let msg = expect_ok_message(resp)?;
            println!(
                "{}",
                msg.unwrap_or_else(|| "Active job cancelled.".to_string())
            );
            Ok(())
        }
        Command::Release => {
            let resp = send_request(&cli.socket, &IpcRequest::ReleaseAll).await?;
            let msg = expect_ok_message(resp)?;
            println!(
                "{}",
                msg.unwrap_or_else(|| "All HID inputs released.".to_string())
            );
            Ok(())
        }
        Command::Snapshot { output } => {
            let resp = send_request(&cli.socket, &IpcRequest::SnapshotPng).await?;
            let payload = expect_ok_payload(resp)?;
            let png_base64 = match payload {
                Some(IpcPayload::SnapshotBase64 { png_base64 }) => png_base64,
                other => bail!("unexpected payload for snapshot: {other:?}"),
            };
            let png_bytes = base64::engine::general_purpose::STANDARD
                .decode(png_base64.as_bytes())
                .context("failed to decode base64 PNG snapshot from kvmkitd")?;
            write_snapshot_bytes(output.as_deref(), &png_bytes)?;
            Ok(())
        }
        Command::Media { command } => match command {
            MediaCommand::List => {
                let resp = send_request(&cli.socket, &IpcRequest::MediaList).await?;
                let payload = expect_ok_payload(resp)?;
                match payload {
                    Some(IpcPayload::MediaStatus(media)) => {
                        print_media_status(&media);
                        Ok(())
                    }
                    other => bail!("unexpected payload for media list: {other:?}"),
                }
            }
            MediaCommand::Attach { name } => {
                let resp = send_request(&cli.socket, &IpcRequest::MediaAttach { name }).await?;
                let msg = expect_ok_message(resp)?;
                println!("{}", msg.unwrap_or_else(|| "Media attached.".to_string()));
                Ok(())
            }
            MediaCommand::Detach => {
                let resp = send_request(&cli.socket, &IpcRequest::MediaDetach).await?;
                let msg = expect_ok_message(resp)?;
                println!("{}", msg.unwrap_or_else(|| "Media detached.".to_string()));
                Ok(())
            }
        },
        Command::Usb { command } => match command {
            UsbCommand::Reconnect => {
                let resp = send_request(&cli.socket, &IpcRequest::UsbReconnect).await?;
                let msg = expect_ok_message(resp)?;
                println!(
                    "{}",
                    msg.unwrap_or_else(|| "USB gadget reconnected.".to_string())
                );
                Ok(())
            }
        },
        Command::Auth { command } => run_auth_command(command, &cli.auth_file, &cli.socket).await,
    }
}

fn expect_ok_payload(resp: IpcResponse) -> Result<Option<IpcPayload>> {
    match resp {
        IpcResponse::Ok { data, .. } => Ok(data),
        IpcResponse::Error { code, message } => bail!("{code}: {message}"),
    }
}

fn expect_ok_message(resp: IpcResponse) -> Result<Option<String>> {
    match resp {
        IpcResponse::Ok { message, .. } => Ok(message),
        IpcResponse::Error { code, message } => bail!("{code}: {message}"),
    }
}

fn read_type_input(file_arg: Option<&str>) -> Result<Zeroizing<String>> {
    match file_arg {
        None | Some("-") => read_bounded_utf8(io::stdin().lock()),
        Some(path) => {
            let file =
                File::open(path).with_context(|| format!("failed to open input file {path}"))?;
            read_bounded_utf8(file)
        }
    }
}

fn read_bounded_utf8<R: Read>(reader: R) -> Result<Zeroizing<String>> {
    let mut raw = Zeroizing::new(Vec::new());
    reader
        .take((MAX_TYPE_TEXT_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .context("failed to read input text")?;
    if raw.len() > MAX_TYPE_TEXT_BYTES {
        bail!("input exceeds {MAX_TYPE_TEXT_BYTES} byte (16 KiB) limit");
    }
    if raw.is_empty() {
        bail!("input text is empty");
    }
    let text = String::from_utf8(std::mem::take(&mut *raw)).map_err(|err| {
        let mut bytes = err.into_bytes();
        bytes.zeroize();
        anyhow::anyhow!("input text is not valid UTF-8")
    })?;
    Ok(Zeroizing::new(text))
}

fn write_snapshot_bytes(output: Option<&Path>, png_bytes: &[u8]) -> Result<()> {
    match output {
        Some(path) => {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts
                .open(path)
                .with_context(|| format!("failed to open snapshot output {}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .with_context(|| {
                        format!("failed to set 0600 permissions on {}", path.display())
                    })?;
            }
            file.write_all(png_bytes)
                .with_context(|| format!("failed to write snapshot to {}", path.display()))?;
            file.flush()
                .with_context(|| format!("failed to flush snapshot to {}", path.display()))?;
            eprintln!("Wrote {} bytes to {}.", png_bytes.len(), path.display());
            Ok(())
        }
        None => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(png_bytes)
                .context("failed to write PNG snapshot to stdout")?;
            stdout.flush().context("failed to flush stdout")?;
            Ok(())
        }
    }
}

fn print_system_status(status: &SystemStatus) {
    println!("Appliance: {} ({})", status.appliance_name, status.board_id);
    if status.video.signal {
        println!(
            "Video:     {}x{} @ {} fps ({} kbps, EDID {})",
            status.video.width,
            status.video.height,
            status.video.fps,
            status.video.bitrate_kbps,
            status.video.edid_mode
        );
    } else {
        println!("Video:     no signal (EDID {})", status.video.edid_mode);
    }
    println!(
        "Viewers:   {} direct, {} webrtc",
        status.viewers_direct, status.viewers_webrtc
    );
    println!(
        "HID:       UDC {}, owner_gen {}, pending_neutral={}, stalls={}",
        status.hid.udc_state,
        status.hid.owner_generation,
        status.hid.pending_neutral,
        status.hid.write_stalls_total
    );
    if let Some(job) = &status.hid.active_job {
        println!(
            "Job:       {:?} ({}, {}/{})",
            job.kind, job.label, job.progress, job.total
        );
    }
    print_switch_state(&status.switch);
    println!(
        "Media:     enabled={}, attached={}, usb_class={}, free={} MiB",
        status.media.enabled,
        status.media.attached_image.as_deref().unwrap_or("none"),
        status.media.usb_class,
        status.media.free_bytes / (1024 * 1024)
    );
    let os = &status.os;
    println!(
        "kvmkit:    {}",
        os.kvmkit_version.as_deref().unwrap_or("unavailable")
    );
    println!(
        "Image ID:  {}",
        os.image_id.as_deref().unwrap_or("unavailable")
    );
    if os.kvmkit_version.is_none() {
        println!("OS build:  {}", os.build_id);
    } else {
        println!(
            "NixOS:     {}",
            os.nixos_build_id.as_deref().unwrap_or("unavailable")
        );
    }
    println!("Kernel:    {}", os.kernel_release);
    println!(
        "OS:        slot {} (committed={}), dm-verity={}, mem={}/{} MiB",
        os.active_slot, os.committed, os.dm_verity, os.mem_used_mib, os.mem_total_mib
    );
}

fn print_switch_state(state: &SwitchState) {
    if !state.configured {
        println!("Switch:    not configured");
        return;
    }
    let port_desc = match (
        state.last_requested_port,
        state.last_requested_name.as_deref(),
    ) {
        (Some(p), Some(name)) => format!("port {p} ({name})"),
        (Some(p), None) => format!("port {p}"),
        (None, _) => "none".to_string(),
    };
    println!(
        "Switch:    last={port_desc}, evidence={:?}, detail={}",
        state.evidence, state.detail
    );
}

fn print_media_status(media: &MediaStatus) {
    println!(
        "Media enabled={}, usb_class={}, read_only={}, attached={}",
        media.enabled,
        media.usb_class,
        media.read_only,
        media.attached_image.as_deref().unwrap_or("none")
    );
    println!(
        "Free space: {} MiB (min floor: {} MiB)",
        media.free_bytes / (1024 * 1024),
        media.min_free_bytes / (1024 * 1024)
    );
    if media.images.is_empty() {
        println!("No media images found.");
        return;
    }
    println!("{:<40}  {:>12}  ATTACHED", "NAME", "SIZE");
    for img in &media.images {
        println!(
            "{:<40}  {:>12}  {}",
            img.name,
            img.size_bytes,
            if img.attached { "yes" } else { "no" }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvmkit_core::auth_schema::parse_api_token;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    #[test]
    fn cli_rejects_positional_text_and_password_arguments() {
        // `type` must never accept text as a CLI positional argument.
        assert!(Cli::try_parse_from(["kvmkitctl", "type", "secret-text"]).is_err());
        // `auth set-password` must never accept password as a CLI positional argument.
        assert!(Cli::try_parse_from(["kvmkitctl", "auth", "set-password", "secret-pass"]).is_err());
    }

    #[test]
    fn cli_validates_hold_duration_and_type_flags() {
        let cli = Cli::try_parse_from(["kvmkitctl", "hold", "F2"]).expect("default hold");
        match cli.command {
            Command::Hold { key, duration } => {
                assert_eq!(key, "F2");
                assert_eq!(duration, 30);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(Cli::try_parse_from(["kvmkitctl", "hold", "F2", "--duration", "0"]).is_err());
        assert!(Cli::try_parse_from(["kvmkitctl", "hold", "F2", "--duration", "121"]).is_err());
        assert!(Cli::try_parse_from(["kvmkitctl", "hold", "F2", "--duration", "120"]).is_ok());

        // --slow and --delay-ms are mutually exclusive.
        assert!(Cli::try_parse_from(["kvmkitctl", "type", "--slow", "--delay-ms", "50"]).is_err());
    }

    #[test]
    fn read_bounded_utf8_enforces_16_kib_limit() {
        let exact = vec![b'a'; MAX_TYPE_TEXT_BYTES];
        let parsed = read_bounded_utf8(io::Cursor::new(exact)).expect("exact 16 KiB allowed");
        assert_eq!(parsed.len(), MAX_TYPE_TEXT_BYTES);

        let over = vec![b'a'; MAX_TYPE_TEXT_BYTES + 1];
        assert!(read_bounded_utf8(io::Cursor::new(over)).is_err());
        assert!(read_bounded_utf8(io::Cursor::new(Vec::<u8>::new())).is_err());
        assert!(read_bounded_utf8(io::Cursor::new(vec![0xff, 0xfe, 0xfd])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn write_snapshot_bytes_creates_0600_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("snap.png");
        let payload = b"\x89PNG\r\n\x1a\nsecret-screen";
        write_snapshot_bytes(Some(&path), payload).expect("write snapshot");

        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read(&path).expect("read"), payload);
    }

    #[tokio::test]
    async fn end_to_end_snapshot_and_auth_reload_over_unix_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let auth_path = dir.path().join("auth.json");
        let png_out = dir.path().join("frame.png");
        let fake_png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        let encoded_png = base64::engine::general_purpose::STANDARD.encode(&fake_png);

        let listener = UnixListener::bind(&sock_path).expect("bind unix socket");
        let server = tokio::spawn(async move {
            let mut seen_ops = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read req");
                let req: IpcRequest = serde_json::from_str(&line).expect("decode req");
                let resp = match req {
                    IpcRequest::SnapshotPng => {
                        seen_ops.push("snapshot".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: Some(IpcPayload::SnapshotBase64 {
                                png_base64: encoded_png.clone(),
                            }),
                        }
                    }
                    IpcRequest::AuthReload {
                        revoke_all_sessions: false,
                        revoke_token_id: None,
                    } => {
                        seen_ops.push("reload_create".to_string());
                        IpcResponse::Ok {
                            message: Some("reloaded".to_string()),
                            data: None,
                        }
                    }
                    IpcRequest::AuthReload {
                        revoke_all_sessions: false,
                        revoke_token_id: Some(id),
                    } => {
                        seen_ops.push(format!("reload_revoke:{id}"));
                        IpcResponse::Ok {
                            message: Some("revoked".to_string()),
                            data: None,
                        }
                    }
                    other => panic!("unexpected IPC request: {other:?}"),
                };
                let mut out = serde_json::to_vec(&resp).expect("serialize resp");
                out.push(b'\n');
                stream.write_all(&out).await.expect("write resp");
                stream.flush().await.expect("flush resp");
            }
            seen_ops
        });

        // 1. Snapshot over IPC -> decoded PNG file.
        let snap_cli = Cli::try_parse_from([
            "kvmkitctl",
            "--socket",
            sock_path.to_str().expect("utf8"),
            "snapshot",
            "-o",
            png_out.to_str().expect("utf8"),
        ])
        .expect("parse snapshot");
        dispatch(snap_cli).await.expect("dispatch snapshot");
        assert_eq!(std::fs::read(&png_out).expect("read png"), fake_png);

        // 2. Token create -> writes auth.json + notifies daemon.
        let create_cli = Cli::try_parse_from([
            "kvmkitctl",
            "--socket",
            sock_path.to_str().expect("utf8"),
            "--auth-file",
            auth_path.to_str().expect("utf8"),
            "auth",
            "token-create",
            "--label",
            "ops-script",
            "--scope",
            "admin",
            "--expires-days",
            "14",
        ])
        .expect("parse token-create");
        dispatch(create_cli).await.expect("dispatch token-create");

        let tokens = auth_cmd::list_tokens_in_file(&auth_path).expect("list tokens");
        assert_eq!(tokens.len(), 1);
        let token_id = tokens[0].id.clone();
        assert!(parse_api_token(&format!("kvmk_{token_id}_{}", "A".repeat(43))).is_some());

        // 3. Token revoke -> removes token from auth.json + notifies daemon with revoke_token_id.
        let revoke_cli = Cli::try_parse_from([
            "kvmkitctl",
            "--socket",
            sock_path.to_str().expect("utf8"),
            "--auth-file",
            auth_path.to_str().expect("utf8"),
            "auth",
            "token-revoke",
            &token_id,
        ])
        .expect("parse token-revoke");
        dispatch(revoke_cli).await.expect("dispatch token-revoke");
        assert!(
            auth_cmd::list_tokens_in_file(&auth_path)
                .expect("list after revoke")
                .is_empty()
        );

        let seen = server.await.expect("server join");
        assert_eq!(
            seen,
            vec![
                "snapshot".to_string(),
                "reload_create".to_string(),
                format!("reload_revoke:{token_id}")
            ]
        );
    }

    #[tokio::test]
    async fn end_to_end_type_from_file_sends_delay_and_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let input_file = dir.path().join("paste.txt");
        std::fs::write(&input_file, "hello world\n").expect("write paste file");

        let listener = UnixListener::bind(&sock_path).expect("bind unix socket");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read");
            let req: IpcRequest = serde_json::from_str(&line).expect("decode");
            let resp = IpcResponse::Ok {
                message: Some("ok".to_string()),
                data: None,
            };
            let mut out = serde_json::to_vec(&resp).expect("encode");
            out.push(b'\n');
            stream.write_all(&out).await.expect("write");
            stream.flush().await.expect("flush");
            req
        });

        let cli = Cli::try_parse_from([
            "kvmkitctl",
            "--socket",
            sock_path.to_str().expect("utf8"),
            "type",
            "--slow",
            "--file",
            input_file.to_str().expect("utf8"),
        ])
        .expect("parse type");
        dispatch(cli).await.expect("dispatch type");

        match server.await.expect("join") {
            IpcRequest::TypeText { text, delay_ms } => {
                assert_eq!(text, "hello world\n");
                assert_eq!(delay_ms, SLOW_TYPE_DELAY_MS);
            }
            other => panic!("expected TypeText, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn end_to_end_control_media_usb_and_session_revoke_commands() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let sock_str = sock_path.to_str().expect("utf8").to_string();

        let listener = UnixListener::bind(&sock_path).expect("bind unix socket");
        let server = tokio::spawn(async move {
            let mut ops = Vec::new();
            for _ in 0..7 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read");
                let req: IpcRequest = serde_json::from_str(&line).expect("decode");
                let resp = match req {
                    IpcRequest::HoldKey { key, duration_secs } => {
                        ops.push(format!("hold:{key}:{duration_secs}"));
                        IpcResponse::Ok {
                            message: Some("holding".to_string()),
                            data: None,
                        }
                    }
                    IpcRequest::CancelJob => {
                        ops.push("cancel".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    IpcRequest::ReleaseAll => {
                        ops.push("release".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    IpcRequest::MediaAttach { name } => {
                        ops.push(format!("media_attach:{name}"));
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    IpcRequest::MediaDetach => {
                        ops.push("media_detach".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    IpcRequest::UsbReconnect => {
                        ops.push("usb_reconnect".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    IpcRequest::AuthRevokeSessions => {
                        ops.push("session_revoke".to_string());
                        IpcResponse::Ok {
                            message: None,
                            data: None,
                        }
                    }
                    other => panic!("unexpected req: {other:?}"),
                };
                let mut out = serde_json::to_vec(&resp).expect("encode");
                out.push(b'\n');
                stream.write_all(&out).await.expect("write");
                stream.flush().await.expect("flush");
            }
            ops
        });

        let invocations: Vec<Vec<&str>> = vec![
            vec![
                "kvmkitctl",
                "--socket",
                &sock_str,
                "hold",
                "Delete",
                "--duration",
                "45",
            ],
            vec!["kvmkitctl", "--socket", &sock_str, "cancel"],
            vec!["kvmkitctl", "--socket", &sock_str, "release"],
            vec![
                "kvmkitctl",
                "--socket",
                &sock_str,
                "media",
                "attach",
                "rescue.iso",
            ],
            vec!["kvmkitctl", "--socket", &sock_str, "media", "detach"],
            vec!["kvmkitctl", "--socket", &sock_str, "usb", "reconnect"],
            vec!["kvmkitctl", "--socket", &sock_str, "auth", "session-revoke"],
        ];

        for args in invocations {
            let cli = Cli::try_parse_from(args).expect("parse cli");
            dispatch(cli).await.expect("dispatch cli");
        }

        let ops = server.await.expect("join server");
        assert_eq!(
            ops,
            vec![
                "hold:Delete:45",
                "cancel",
                "release",
                "media_attach:rescue.iso",
                "media_detach",
                "usb_reconnect",
                "session_revoke",
            ]
        );
    }
}
