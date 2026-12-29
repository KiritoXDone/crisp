use super::{
    IconName, Locale, Message, SettingsView, SyncReply, SyncRequest, SyncRoutePeerDto, Ui, card,
    detail, enabled_badge, i18n, t,
};
use crisp_ipc::{SyncProbeRouteDto, SyncRouteSourceDto as Source};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Panel {
    listeners: Vec<String>,
    challenge: Option<(String, String, Instant)>,
    probe: Option<(String, Vec<SyncProbeRouteDto>)>,
    unpairing: Option<String>,
}

impl SettingsView {
    pub(super) fn handle_sync(&mut self, reply: SyncReply) {
        let l = i18n::resolve_locale(self.preferences.language);
        match reply {
            SyncReply::RouteStatus {
                enabled,
                device_id_hex,
                listen_addrs,
                paired_count,
                tailscale_available,
            } => {
                self.sync_panel.listeners = listen_addrs;
                self.status = Some(SyncReply::Status {
                    enabled,
                    device_id_hex,
                    listen_addr: self.sync_panel.listeners.first().cloned(),
                    paired_count,
                    tailscale_available,
                });
            }
            reply @ SyncReply::Status { .. } => {
                if let SyncReply::Status { listen_addr, .. } = &reply {
                    self.sync_panel.listeners = listen_addr.iter().cloned().collect();
                }
                self.status = Some(reply);
            }
            SyncReply::Peers(peers) => {
                self.peers = peers
                    .into_iter()
                    .map(|peer| SyncRoutePeerDto {
                        peer,
                        routes: vec![],
                    })
                    .collect()
            }
            SyncReply::RoutePeers(peers) => {
                self.peers = peers;
                self.sync_panel.probe = None;
            }
            SyncReply::PairingChallenge {
                sas, challenge_id, ..
            } => {
                self.sync_panel.challenge = Some((sas, challenge_id, Instant::now()));
                self.notice.clear();
            }
            SyncReply::SasPrompt { .. } => {
                self.notice = t(
                    l,
                    "请在两台设备上确认配对",
                    "Pairing requires confirmation on both devices",
                )
                .into()
            }
            SyncReply::ProbeResult {
                device_id_hex,
                selected_address,
                selected_via_tailscale,
                routes,
            } => {
                if let Some(entry) = self
                    .peers
                    .iter_mut()
                    .find(|e| e.peer.device_id_hex == device_id_hex)
                {
                    entry.peer.online = selected_address.is_some();
                    for route in &mut entry.routes {
                        route.active = Some(&route.address) == selected_address.as_ref();
                        if route.active && route.source == Source::Discovered {
                            route.source = Source::Learned;
                        }
                    }
                    if let (Some(address), Some(tail)) = (selected_address, selected_via_tailscale)
                    {
                        entry.peer.address = address;
                        entry.peer.via_tailscale = tail;
                    }
                }
                self.notice = if selected_via_tailscale.is_some() {
                    t(l, "已验证设备路由", "Peer routes checked")
                } else {
                    t(l, "没有可用路由", "No reachable route")
                }
                .into();
                self.sync_panel.probe = Some((device_id_hex, routes));
            }
            SyncReply::Ack(text) if text == "disabled" => {
                self.sync_panel = Panel::default();
                self.peers.clear();
                if let Some(SyncReply::Status {
                    enabled,
                    listen_addr,
                    ..
                }) = &mut self.status
                {
                    *enabled = false;
                    *listen_addr = None;
                }
                self.notice = t(l, "同步已停用", "Sync disabled").into();
            }
            SyncReply::Ack(text) if text == "unpaired" => {
                if let Some(id) = self.sync_panel.unpairing.take() {
                    self.peers.retain(|e| e.peer.device_id_hex != id);
                    if let Some(SyncReply::Status { paired_count, .. }) = &mut self.status {
                        *paired_count = paired_count.saturating_sub(1);
                    }
                }
                self.notice = t(l, "已取消配对", "Unpaired").into();
            }
            SyncReply::Ack(text)
                if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                self.notice = t(
                    l,
                    "配对成功，请刷新设备列表",
                    "Paired. Refresh the device list.",
                )
                .into();
            }
            SyncReply::Ack(text) => self.notice = text,
        }
    }

    pub(super) fn sync(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let enabled = matches!(self.status, Some(SyncReply::Status { enabled: true, .. }));
        let mut request = None;
        card(ui, |ui| {
            ui.text(i18n::sync_policy(l))
                .w_fill()
                .font_semibold()
                .text_sm();
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let label = if enabled {
                    t(l, "停用同步", "Disable sync")
                } else {
                    t(l, "启用同步", "Enable sync")
                };
                if ui
                    .button(label)
                    .small()
                    .when(!enabled, |b| b.primary())
                    .clicked()
                {
                    request = Some(SyncRequest::SetEnabled(!enabled));
                }
                if ui
                    .button(t(l, "刷新状态", "Refresh status"))
                    .icon(IconName::Refresh)
                    .small()
                    .clicked()
                {
                    request = Some(SyncRequest::Status);
                }
                if ui
                    .button(t(l, "查看设备", "List peers"))
                    .icon(IconName::Laptop)
                    .small()
                    .clicked()
                {
                    request = Some(SyncRequest::ListPeers);
                }
            });
            if let Some(SyncReply::Status {
                device_id_hex,
                paired_count,
                tailscale_available,
                ..
            }) = &self.status
            {
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    enabled_badge(ui, l, enabled);
                    ui.text(format_args!(
                        "{} · {paired_count}",
                        t(l, "已配对", "Paired")
                    ))
                    .text_sm();
                    ui.badge(if *tailscale_available {
                        t(l, "Tailscale 可用", "Tailscale available")
                    } else {
                        t(l, "Tailscale 不可用", "Tailscale unavailable")
                    });
                });
                detail(ui, t(l, "设备 ID", "Device ID"), device_id_hex);
                for addr in &self.sync_panel.listeners {
                    let tail = addr
                        .parse()
                        .ok()
                        .and_then(crisp_core::sync_route::classify_endpoint)
                        == Some(crisp_core::sync_route::RouteKind::Tailscale);
                    detail(ui, if tail { "Tailscale" } else { "LAN" }, addr);
                }
                if enabled
                    && self.sync_panel.challenge.is_none()
                    && ui
                        .button(t(l, "接受配对", "Accept pairing"))
                        .small()
                        .clicked()
                {
                    self.notice =
                        t(l, "正在等待另一台设备配对", "Waiting for a pairing request").into();
                    request = Some(SyncRequest::Pair {
                        address: "listen".into(),
                    });
                }
            } else {
                ui.text(t(l, "同步状态未知", "Sync status unknown")).muted();
            }
        });
        if let Some((sas, token, start)) = &self.sync_panel.challenge {
            if start.elapsed() >= Duration::from_secs(25) {
                self.sync_panel.challenge = None;
                self.notice = t(l, "配对已超时", "Pairing expired").into();
            } else {
                card(ui, |ui| {
                    ui.text(t(
                        l,
                        "请核对两台设备上的六位数字",
                        "Compare all six digits on both devices",
                    ))
                    .w_fill();
                    ui.heading(sas);
                    ui.row().gap(8).children(|ui| {
                        for (accepted, label) in [
                            (true, t(l, "数字相同，确认", "Codes match")),
                            (false, t(l, "拒绝", "Reject")),
                        ] {
                            if ui.button(label).small().clicked() {
                                request = Some(SyncRequest::ConfirmSas {
                                    address: token.clone(),
                                    accepted,
                                });
                            }
                        }
                    });
                });
            }
        }
        for entry in &self.peers {
            let peer = &entry.peer;
            let probe = self
                .sync_panel
                .probe
                .as_ref()
                .filter(|(id, _)| id == &peer.device_id_hex)
                .map(|(_, r)| r.as_slice())
                .unwrap_or_default();
            ui.key((&peer.device_id_hex, &peer.address), |ui| {
                card(ui, |ui| {
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        ui.text(&peer.name).w_fill().font_semibold().truncate();
                        if peer.paired {
                            ui.badge(t(l, "已配对", "Paired"))
                                .success()
                                .icon(IconName::ShieldCheck);
                        } else {
                            ui.badge(t(l, "未配对", "Unpaired")).warning();
                        }
                        ui.badge(if peer.online {
                            t(l, "在线", "Online")
                        } else {
                            t(l, "离线", "Offline")
                        });
                    });
                    if entry.routes.is_empty() {
                        detail(
                            ui,
                            if peer.via_tailscale {
                                "Tailscale"
                            } else {
                                "LAN"
                            },
                            &peer.address,
                        );
                    }
                    for route in &entry.routes {
                        ui.row().w_fill().gap(6).items_center().children(|ui| {
                            let transport = i18n::sync_transport(l, route.via_tailscale);
                            if route.active {
                                ui.badge(transport).success();
                            } else {
                                ui.text(transport).text_sm().muted();
                            }
                            ui.text(&route.address).w_fill().text_sm().selectable();
                            if let Some(result) = probe.iter().find(|p| p.address == route.address)
                            {
                                if let Some(ms) = result.rtt_ms {
                                    ui.text(format_args!("{ms} ms")).text_sm();
                                } else {
                                    ui.badge(t(l, "不可达", "Unreachable")).warning();
                                }
                            } else if route.source == Source::Discovered {
                                ui.badge(t(l, "未验证", "Unverified"));
                            }
                        });
                    }
                    ui.row().w_fill().gap(8).children(|ui| {
                        if peer.paired {
                            if enabled && ui.button(t(l, "测试路由", "Probe")).small().clicked()
                            {
                                request = Some(SyncRequest::ProbePeer(peer.device_id_hex.clone()));
                            }
                            if ui.button(t(l, "取消配对", "Unpair")).small().clicked() {
                                self.sync_panel.unpairing = Some(peer.device_id_hex.clone());
                                request = Some(SyncRequest::Unpair(peer.device_id_hex.clone()));
                            }
                        } else if enabled && ui.button(t(l, "配对", "Pair")).small().clicked() {
                            request = Some(SyncRequest::Pair {
                                address: peer.address.clone(),
                            });
                        }
                    });
                });
            });
        }
        if let Some(r) = request {
            if matches!(r, SyncRequest::ConfirmSas { .. }) {
                self.sync_panel.challenge = None;
            }
            *message = Some(Message::SyncControlRequest(r));
        }
    }
}
