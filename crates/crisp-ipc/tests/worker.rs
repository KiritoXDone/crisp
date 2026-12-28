//! Spawn this integration test as a real child to exercise both ends of
//! the private worker transport without depending on a vision backend.
use crisp_core::{Generation, SessionId};
use crisp_ipc::{
    Frame, Generations, Leases, Message, ReadOnlySnapshot, Snapshot, VisionJobKind,
    VisionResponseDto, inherited, probe, set_timeout, spawn_worker,
};
use std::{
    env, io,
    process::{Command, Stdio},
    time::Duration,
};

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(5));

fn hello(pid: u32) -> Frame {
    Frame {
        session_id: SessionId(0),
        request_id: 0,
        message: Message::Hello(pid),
    }
}

fn negotiated() -> Frame {
    Frame {
        session_id: SessionId(19),
        request_id: 0,
        message: Message::Negotiated(25_000),
    }
}

fn request() -> Frame {
    Frame {
        session_id: SessionId(19),
        request_id: 7,
        message: Message::VisionRequest {
            job_id: 11,
            kind: VisionJobKind::Ocr,
            languages: vec!["zh".into()],
        },
    }
}

fn response() -> Message {
    Message::VisionResponse(VisionResponseDto {
        job_id: 11,
        spans: vec![],
        qrs: vec![],
        pii_boxes: vec![],
        markdown_table: None,
    })
}

fn run_child() -> io::Result<()> {
    let mut channel = inherited()?;
    set_timeout(&channel, TIMEOUT)?;
    hello(std::process::id()).write(&mut channel)?;
    assert_eq!(Frame::read(&mut channel)?, negotiated());
    let job = Frame::read(&mut channel)?;
    assert_eq!(job, request());
    let ready = Frame::read(&mut channel)?;
    let Message::SnapshotReady(desc) = ready.message else {
        panic!("expected a snapshot");
    };
    assert_eq!(ready, job.reply(Message::SnapshotReady(desc)));
    Generations::default().accept(&desc)?;
    let view = ReadOnlySnapshot::receive(&channel, &desc)?;
    job.reply(Message::SnapshotMapped(desc.key()))
        .write(&mut channel)?;
    assert!(view.pixels().iter().all(|&pixel| pixel == 42));
    drop(view);
    job.reply(Message::SnapshotReleased(desc.key()))
        .write(&mut channel)?;
    job.reply(response()).write(&mut channel)
}

#[test]
fn worker_inherits_a_private_channel_and_maps_a_snapshot() -> io::Result<()> {
    const CHILD: &str = "CRISP_IPC_TEST_WORKER";
    if env::var_os(CHILD).is_some() {
        return run_child();
    }
    let mut desc = probe::descriptor(Generation(1));
    desc.height = 1;
    desc.byte_len = desc.stride.into();
    let mut leases = Leases::default();
    let snapshot = leases.issue(Snapshot::create(desc, |pixels| pixels.fill(42))?)?;
    let (mut child, mut channel) = spawn_worker(
        Command::new(env::current_exe()?)
            .args([
                "--exact",
                "worker_inherits_a_private_channel_and_maps_a_snapshot",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::null()),
    )?;
    set_timeout(&channel, TIMEOUT)?;
    assert_eq!(Frame::read(&mut channel)?, hello(child.id()));
    negotiated().write(&mut channel)?;
    let job = request();
    job.write(&mut channel)?;
    job.reply(Message::SnapshotReady(desc))
        .write(&mut channel)?;
    snapshot.send(&channel, &child)?;
    assert_eq!(
        Frame::read(&mut channel)?,
        job.reply(Message::SnapshotMapped(desc.key()))
    );
    leases.mapped(desc.key())?;
    assert_eq!(
        Frame::read(&mut channel)?,
        job.reply(Message::SnapshotReleased(desc.key()))
    );
    leases.release(desc.key())?;
    assert_eq!(Frame::read(&mut channel)?, job.reply(response()));
    assert_eq!(leases.count(), 0);
    assert!(child.wait()?.success());
    Ok(())
}
