//! Real agents and loopback sockets, no access to either OS clipboard.
use super::{Agent, until};
use crisp_sync::{DeviceId, LanAnnouncement};
use serde_json::Value;
use std::{
    net::{SocketAddr, TcpStream, UdpSocket},
    process::{Output, Stdio},
    time::Duration,
};

fn agent(discovery: Option<SocketAddr>) -> Agent {
    Agent::configured(500, |cmd, _| {
        cmd.arg("--no-clipboard")
            .env("CRISP_SYNC_BIND_ADDRS", "127.0.0.1:0")
            .env("CRISP_SYNC_TAILSCALE", "0")
            .env("CRISP_SYNC_DISCOVERY", "0");
        if let Some(addr) = discovery {
            cmd.env("CRISP_SYNC_DISCOVERY", "1")
                .env("CRISP_SYNC_DISCOVERY_ADDR", addr.to_string());
        }
    })
}

fn reply(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn sync(agent: &Agent, args: &[&str]) -> Value {
    reply(agent.command("sync").args(args).output().unwrap())
}

fn pair(receiver: &Agent, sender: &Agent, addr: &str, approve: bool) {
    let accept = receiver
        .command("sync")
        .arg("accept")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let sender_prompt = sync(sender, &["pair", addr]);
    let receiver_prompt = reply(accept.wait_with_output().unwrap());
    let left = &sender_prompt["SasPrompt"];
    let right = &receiver_prompt["SasPrompt"];
    let sas = left["sas"].as_str().unwrap();
    assert!(sas.len() == 6 && sas.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(right["sas"], sas);
    let confirm = receiver
        .command("sync")
        .args(["confirm", right["challenge_id"].as_str().unwrap(), "yes"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let decision = sender
        .command("sync")
        .args([
            "confirm",
            left["challenge_id"].as_str().unwrap(),
            if approve { "yes" } else { "no" },
        ])
        .output()
        .unwrap();
    for output in [decision, confirm.wait_with_output().unwrap()] {
        assert_eq!(output.status.success(), approve, "{output:?}");
        if !approve {
            assert!(String::from_utf8_lossy(&output.stderr).contains("PermissionDenied"));
        }
    }
    for side in [receiver, sender] {
        assert_eq!(
            sync(side, &["status"])["Status"]["paired_count"],
            u8::from(approve)
        );
    }
}

#[test]
fn declining_then_retrying_and_revoking_a_discovered_peer() {
    let port = UdpSocket::bind("127.0.0.1:0").unwrap();
    let udp = port.local_addr().unwrap();
    let receiver = agent(Some(udp));
    let sender = agent(None);
    drop(port);
    let status = sync(&receiver, &["enable"]);
    let addr = status["Status"]["listen_addr"].as_str().unwrap();
    let other = sync(&sender, &["enable"]);
    let peer = &other["Status"];
    let id = peer["device_id_hex"].as_str().unwrap();
    let mut beacon = LanAnnouncement {
        version: 1,
        device_id: DeviceId(std::array::from_fn(|i| {
            u8::from_str_radix(&id[2 * i..][..2], 16).unwrap()
        })),
        name: "Nearby".into(),
        lan_addrs: vec![peer["listen_addr"].as_str().unwrap().parse().unwrap()],
    };
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.send_to(&beacon.encode().unwrap(), udp).unwrap();
    until(|| sync(&receiver, &["peers"])["Peers"][0]["device_id_hex"] == id);
    assert_eq!(sync(&receiver, &["peers"])["Peers"][0]["paired"], false);
    pair(&receiver, &sender, addr, false);
    pair(&receiver, &sender, addr, true);
    let probe = sync(&receiver, &["probe", id]);
    assert_eq!(
        probe["ProbeResult"]["selected_address"],
        peer["listen_addr"]
    );
    sync(&receiver, &["unpair", id]);
    // Discovery may still list the same sender, but cannot restore its trust.
    beacon.name = "Seen again".into();
    socket.send_to(&beacon.encode().unwrap(), udp).unwrap();
    until(|| sync(&receiver, &["peers"])["Peers"][0]["name"] == beacon.name);
    assert_eq!(sync(&receiver, &["peers"])["Peers"][0]["paired"], false);
    assert!(
        !receiver
            .command("sync")
            .args(["probe", id])
            .output()
            .unwrap()
            .status
            .success()
    );
    for endpoint in [&sender, &receiver] {
        sync(endpoint, &["disable"]);
        let state = sync(endpoint, &["status"]);
        assert_eq!(state["Status"]["enabled"], false);
        assert_eq!(state["Status"]["listen_addrs"], serde_json::json!([]));
    }
    assert!(UdpSocket::bind(udp).is_ok());
    for endpoint in [addr, peer["listen_addr"].as_str().unwrap()] {
        let tcp = endpoint.parse().unwrap();
        assert!(TcpStream::connect_timeout(&tcp, Duration::from_secs(1)).is_err());
    }
}
