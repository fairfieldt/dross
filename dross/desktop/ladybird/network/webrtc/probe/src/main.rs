extern crate dross_host;
use dross_rt::{
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{Memory, Message, OwnedHandle},
    protocol::{
        directory::{Client, ENDPOINT_RIGHTS},
        schema::{PROTOCOL_NETWORK, PROTOCOL_RESOLVER},
    },
};
use ladybird_webrtc::ipc::{
    self, ClientMessage as Event, ServerMessage as Answer, Transport, server,
};
use libipc_rust::EndpointMessage;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    os::dross::net::{TcpListenerExt, UdpSocketExt},
};
fn entropy(bytes: &mut [u8]) -> Result<(), getrandom02::Error> {
    dross_rt::sys::random(bytes).map_err(|_| getrandom02::Error::UNSUPPORTED)
}
getrandom02::register_custom_getrandom!(entropy);
fn take(boot: &mut Bootstrap, name: &str) -> OwnedHandle {
    let index = boot
        .handles
        .iter()
        .position(|(key, _)| key == name)
        .expect(name);
    unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(index).1) }
}
fn grant(message: &mut Message, name: &str, handle: OwnedHandle) {
    message
        .try_extend_bytes(format!("@{name}\n").as_bytes())
        .unwrap();
    message.try_push_handle(handle).unwrap();
}
fn network() {
    let links = dross_host::network_links(Deadline::from_now(Duration::from_secs(5))).unwrap();
    assert!(
        links
            .into_iter()
            .flatten()
            .any(|link| link.up && link.address == Some([192, 0, 2, 1]))
    );
    let address = (Ipv4Addr::UNSPECIFIED, 0).into();
    let first = UdpSocket::bind_with_reuse(&address, true).unwrap();
    let address = first.local_addr().unwrap();
    let second = UdpSocket::bind_with_reuse(&address, true).unwrap();
    assert!(UdpSocket::bind(address).is_err());
    first.set_broadcast(true).unwrap();
    assert!(first.broadcast().unwrap());
    let group = Ipv4Addr::new(224, 0, 0, 251);
    let interface = Ipv4Addr::new(192, 0, 2, 1);
    for socket in [&first, &second] {
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        socket.join_multicast_v4(&group, &interface).unwrap();
        assert!(socket.join_multicast_v4(&group, &interface).is_err());
    }
    let sender = UdpSocket::bind((interface, 0)).unwrap();
    sender.set_multicast_loop_v4(true).unwrap();
    sender
        .send_to(b"multicast", (group, address.port()))
        .unwrap();
    for socket in [&first, &second] {
        let mut bytes = [0; 16];
        let count = socket.recv(&mut bytes).unwrap();
        assert_eq!(&bytes[..count], b"multicast");
        socket.leave_multicast_v4(&group, &interface).unwrap();
        assert!(socket.leave_multicast_v4(&group, &interface).is_err());
        assert!(
            socket
                .join_multicast_v4(&Ipv4Addr::LOCALHOST, &interface)
                .is_err()
        );
    }
    for _ in 0..16 {
        let listener =
            TcpListener::bind_with_reuse(&(Ipv4Addr::LOCALHOST, 0).into(), true).unwrap();
        let address = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(address).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        drop(listener);
        // Close acknowledges port release while accepted connections remain alive.
        let replacement = TcpListener::bind_with_reuse(&address, true).unwrap();
        client.write_all(b"live").unwrap();
        let mut bytes = [0; 4];
        accepted.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"live");
        accepted.write_all(b"reply").unwrap();
        let mut bytes = [0; 5];
        client.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"reply");
        drop((replacement, accepted, client));
    }
    println!(
        "ladybird-webrtc: native link discovery, TCP/UDP reuse and multicast lifecycle passed"
    );
}
enum Incoming {
    Event(Event),
    Answer(Answer),
}
struct ClientSide {
    transport: Transport,
    pending: VecDeque<Incoming>,
    candidate_id: u64,
    relay: bool,
}
impl ClientSide {
    fn post<M: EndpointMessage>(&self, message: &M) {
        ipc::send(&self.transport, message).unwrap();
    }
    fn read(&mut self) -> Incoming {
        self.transport
            .wait_until_readable(Some(dross_rt::sys::after_ms(15_000)));
        let (bytes, attachments) = self
            .transport
            .try_receive()
            .expect("WebRTC service reply deadline")
            .into_parts();
        assert!(attachments.is_empty());
        match Event::decode(bytes.as_ref(), vec![]) {
            Ok(event) => Incoming::Event(event),
            Err(_) => Incoming::Answer(Answer::decode(bytes.as_ref(), attachments).unwrap()),
        }
    }
    fn candidate(&mut self, message: &Incoming) {
        if !self.relay {
            return;
        }
        if let Incoming::Event(Event::OnIceCandidate(event)) = message {
            if let Some(candidate) = &event.candidate {
                self.candidate_id += 1;
                self.post(&server::AddIceCandidate {
                    pc_id: if event.pc_id == 1 { 2 } else { 1 },
                    request_id: self.candidate_id,
                    candidate: candidate.clone(),
                    sdp_mid: event.sdp_mid.clone(),
                    sdp_mline_index: event.sdp_mline_index,
                    ufrag: None,
                });
            }
        }
    }
    fn wait(&mut self, predicate: impl Fn(&Incoming) -> bool) -> Incoming {
        if let Some(index) = self.pending.iter().position(&predicate) {
            return self.pending.remove(index).unwrap();
        }
        let deadline = dross_rt::sys::after_ms(30_000);
        loop {
            assert!(
                dross_rt::sys::clock() < deadline,
                "WebRTC expected event deadline"
            );
            let message = self.read();
            self.candidate(&message);
            if predicate(&message) {
                return message;
            }
            assert!(self.pending.len() < 2048);
            self.pending.push_back(message);
        }
    }
    fn create(&mut self, pc_id: u64) {
        self.post(&server::CreatePeerConnection { pc_id, configuration: r#"{"ice_servers":[],"ice_transport_policy":"all","bundle_policy":"balanced","ice_candidate_pool_size":0,"host_candidates":"exposed"}"#.to_string().into() });
        let Incoming::Answer(Answer::CreatePeerConnectionResponse(value)) =
            self.wait(|x| matches!(x, Incoming::Answer(Answer::CreatePeerConnectionResponse(_))))
        else {
            unreachable!()
        };
        let error = ipc::to_string(value.error);
        assert!(error.is_empty(), "{error}");
    }
    fn offer(&mut self) -> String {
        self.post(&server::CreateOffer {
            pc_id: 1,
            request_id: 1,
            ice_restart: false,
        });
        let Incoming::Event(Event::OnCreateOfferResult(value)) =
            self.wait(|x| matches!(x, Incoming::Event(Event::OnCreateOfferResult(_))))
        else {
            unreachable!()
        };
        assert!(value.ok, "{}", ipc::to_string(value.error_message));
        let sdp = ipc::to_string(value.sdp);
        assert!(sdp.contains("m=application") && sdp.contains("a=fingerprint:sha-256"));
        sdp
    }
    fn description(&mut self, pc_id: u64, local: bool, kind: &str, sdp: &str) {
        if local {
            self.post(&server::SetLocalDescription {
                pc_id,
                request_id: 2,
                sdp_type: kind.to_string().into(),
                sdp: sdp.to_string().into(),
            });
            let Incoming::Event(Event::OnSetLocalDescriptionResult(value)) = self.wait(|x| matches!(x, Incoming::Event(Event::OnSetLocalDescriptionResult(v)) if v.pc_id == pc_id)) else { unreachable!() };
            assert!(value.ok, "{}", ipc::to_string(value.error_message));
        } else {
            self.post(&server::SetRemoteDescription {
                pc_id,
                request_id: 3,
                sdp_type: kind.to_string().into(),
                sdp: sdp.to_string().into(),
            });
            let Incoming::Event(Event::OnSetRemoteDescriptionResult(value)) = self.wait(|x| matches!(x, Incoming::Event(Event::OnSetRemoteDescriptionResult(v)) if v.pc_id == pc_id)) else { unreachable!() };
            assert!(value.ok, "{}", ipc::to_string(value.error_message));
        }
    }
    fn stats(&mut self) {
        self.post(&server::GetStats {
            pc_id: 1,
            request_id: 4,
        });
        let Incoming::Event(Event::OnStats(value)) =
            self.wait(|x| matches!(x, Incoming::Event(Event::OnStats(_))))
        else {
            unreachable!()
        };
        let error = ipc::to_string(value.error);
        assert!(error.is_empty(), "{error}");
        let _: serde_json::Value = serde_json::from_str(&ipc::to_string(value.reports)).unwrap();
    }
}
fn worker(image: &Memory, directory: &mut Client, epoch: &str, allowed: bool) {
    let (transport, control) = Transport::create_paired().unwrap();
    let mut boot = Message::try_from_bytes(
        format!(
            "program WebRTCClient\nboot-epoch {epoch}\n{}",
            if allowed {
                ""
            } else {
                "arg --disable-network\n"
            }
        )
        .as_bytes(),
    )
    .unwrap();
    // The transport's owned endpoint is a native platform handle, not a Unix descriptor.
    grant(&mut boot, "ladybird-control", unsafe {
        OwnedHandle::from_raw(dross_rt::Handle(control.into_raw() as u32))
    });
    if allowed {
        for (name, service, protocol) in [
            ("network-tcp", "net/connect", PROTOCOL_NETWORK),
            ("network", "net/datagram", PROTOCOL_NETWORK),
            ("resolver", "net/resolve", PROTOCOL_RESOLVER),
        ] {
            grant(
                &mut boot,
                name,
                directory
                    .connect(
                        service,
                        protocol,
                        ENDPOINT_RIGHTS,
                        Deadline::from_now(Duration::from_secs(5)),
                    )
                    .unwrap()
                    .endpoint,
            );
        }
    }
    let process = launch::spawn(
        image.as_handle(),
        "Ladybird WebRTCClient",
        boot,
        Default::default(),
    )
    .unwrap();
    let mut client = ClientSide {
        transport,
        pending: VecDeque::new(),
        candidate_id: 100,
        relay: false,
    };
    client
        .transport
        .post_message(vec![0xff, 0, 1], vec![])
        .unwrap();
    client.post(&server::InitTransport { peer_pid: 0 });
    client.wait(|x| matches!(x, Incoming::Answer(Answer::InitTransportResponse(_))));
    client.create(1);
    if allowed {
        client.create(2);
    }
    client.post(&server::AddDataChannel {
        pc_id: 1,
        channel_id: 1,
        label: "native".to_string().into(),
        ordered: true,
        max_packet_life_time: None,
        max_retransmits: None,
        protocol: String::new().into(),
        negotiated: false,
        id: None,
    });
    let offer = client.offer();
    client.description(1, true, "offer", &offer);
    if allowed {
        client.description(2, false, "offer", &offer);
        client.post(&server::CreateAnswer {
            pc_id: 2,
            request_id: 5,
        });
        let Incoming::Event(Event::OnCreateAnswerResult(value)) =
            client.wait(|x| matches!(x, Incoming::Event(Event::OnCreateAnswerResult(_))))
        else {
            unreachable!()
        };
        assert!(value.ok, "{}", ipc::to_string(value.error_message));
        let answer = ipc::to_string(value.sdp);
        client.description(2, true, "answer", &answer);
        client.description(1, false, "answer", &answer);
        client.relay = true;
        // Candidates gathered during SDP exchange must be relayed too.
        let buffered = std::mem::take(&mut client.pending);
        for message in buffered {
            client.candidate(&message);
            client.pending.push_back(message);
        }
        let Incoming::Event(Event::OnDataChannel(value)) =
            client.wait(|x| matches!(x, Incoming::Event(Event::OnDataChannel(_))))
        else {
            unreachable!()
        };
        let remote = value.channel_id;
        for channel_id in [1, remote] {
            client.wait(|x| matches!(x, Incoming::Event(Event::OnDataChannelOpen(v)) if v.channel_id == channel_id));
        }
        client.post(&server::DataChannelSendText {
            channel_id: 1,
            data: "native DTLS/SCTP ✓".to_string().into(),
        });
        let Incoming::Event(Event::OnDataChannelMessageText(value)) =
            client.wait(|x| matches!(x, Incoming::Event(Event::OnDataChannelMessageText(_))))
        else {
            unreachable!()
        };
        assert_eq!(value.channel_id, remote);
        assert_eq!(ipc::to_string(value.data), "native DTLS/SCTP ✓");
        let bytes: Vec<u8> = (0..65536).map(|index| (index % 251) as u8).collect();
        client.post(&server::DataChannelSendBinary {
            channel_id: remote,
            data: bytes.clone().into(),
        });
        let Incoming::Event(Event::OnDataChannelMessageBinary(value)) =
            client.wait(|x| matches!(x, Incoming::Event(Event::OnDataChannelMessageBinary(_))))
        else {
            unreachable!()
        };
        assert_eq!(value.channel_id, 1);
        assert_eq!(value.data.as_slice(), bytes.as_slice());
        client.post(&server::ClosePeerConnection { pc_id: 2 });
    }
    client.stats();
    client.post(&server::ClosePeerConnection { pc_id: 1 });
    drop(client);
    assert_eq!(
        process
            .wait_until(Deadline::from_now(Duration::from_secs(5)))
            .unwrap(),
        0
    );
    println!(
        "ladybird-webrtc: original worker network={allowed} SDP, stats, ownership and EOF exit passed"
    );
}
fn run(mut boot: Bootstrap) {
    let ether_raw = take(&mut boot, "fixture-ethernet").into_raw();
    // Transfer unique ownership to the drain thread; no second reader exists.
    let drain = std::thread::spawn(move || {
        let ether = unsafe { OwnedHandle::from_raw(ether_raw) };
        loop {
            match dross_rt::owned::receive(ether.as_handle(), Deadline::FOREVER) {
                Ok(message) => {
                    assert_eq!(message.handle_count(), 0);
                }
                Err(dross_rt::Error::PeerClosed) => break,
                Err(error) => panic!("isolated Ethernet fixture: {error:?}"),
            }
        }
    });
    network();
    let image = take(&mut boot, "webrtc-image").try_into_memory().unwrap();
    let mut directory = Client::new(take(&mut boot, "services"));
    let epoch = boot.value("boot-epoch").unwrap();
    worker(&image, &mut directory, epoch, false);
    worker(&image, &mut directory, epoch, true);
    // The supervisor reaps netd after this process exits, ending the drain thread.
    drop(drain);
}
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    let boot = dross_host::take_bootstrap().unwrap();
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || run(boot))
        .unwrap()
        .join()
        .unwrap();
    println!("ladybird-webrtc: original service ICE, DTLS, SCTP, data channels and restart passed");
    dross_c_runtime::finish();
}
