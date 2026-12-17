use super::*;
use authenticator::{
    Pin, StatusPinUv, StatusUpdate,
    authenticatorservice::{AuthenticatorService, RegisterArgs, SignArgs},
    crypto::COSEAlgorithm,
    ctap2::server::{
        PublicKeyCredentialDescriptor, PublicKeyCredentialParameters,
        PublicKeyCredentialUserEntity, RelyingParty, ResidentKeyRequirement,
        UserVerificationRequirement,
    },
    statecallback::StateCallback,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use sha2::{Digest, Sha256};
use std::sync::mpsc;

pub enum Prompt {
    Touch,
    Pin(mpsc::Sender<Pin>, Entity<InputState>),
    Choose(
        mpsc::Sender<Option<usize>>,
        Vec<PublicKeyCredentialUserEntity>,
    ),
}

pub struct Ceremony {
    pub prompt: Prompt,
    _updates: gpui_kit::Task<()>,
}

const FAILED: &str = "The security key did not complete verification. Check the key and try again.";
const INVALID: &str = "Unexpected passkey challenge.";

fn bytes(value: &V) -> Result<Vec<u8>> {
    B64.decode(value.as_str().ok_or(INVALID)?)
        .map_err(|_| INVALID.into())
}

fn descriptors(list: &V) -> Result<Vec<PublicKeyCredentialDescriptor>> {
    rows(list)
        .iter()
        .map(|d| {
            Ok(PublicKeyCredentialDescriptor {
                id: bytes(&d["id"])?,
                transports: vec![],
            })
        })
        .collect()
}

fn client_data(origin: &url::Url, registration: bool, options: &V) -> Result<Vec<u8>> {
    let rp = if registration {
        &options["rp"]["id"]
    } else {
        &options["rpId"]
    };
    if origin.domain() != rp.as_str()
        || origin.domain().is_none()
        || bytes(&options["challenge"])?.is_empty()
    {
        return Err(INVALID.into());
    }
    Ok(json!({
        "type":if registration{"webauthn.create"}else{"webauthn.get"},
        "challenge":options["challenge"],
        "origin":origin.origin().ascii_serialization(),
        "crossOrigin":false,
    })
    .to_string()
    .into_bytes())
}

fn verify(api: &Api, operation: &str, updates: async_channel::Sender<StatusUpdate>) -> Result {
    let root = format!("/account/passkeys/{operation}");
    let start = api.post(&format!("{root}/start"), json!({}))?;
    let options = &start["options"]["publicKey"];
    let registration = operation == "register";
    let data = client_data(&api.origin, registration, options)?;
    let origin = api.origin.origin().ascii_serialization();
    let rp = api.origin.domain().ok_or(INVALID)?.to_string();
    let mut service = AuthenticatorService::new().map_err(|_| FAILED)?;
    service.add_detected_transports();
    let (status, messages) = mpsc::channel();
    let (complete, reply) = mpsc::channel::<Result<(Vec<u8>, V)>>();
    let hash = Sha256::digest(&data).into();
    let timeout = 60000;
    if registration {
        let user = &options["user"];
        let args = RegisterArgs {
            client_data_hash: hash,
            origin,
            relying_party: RelyingParty {
                id: rp,
                name: Some("Cairn".into()),
            },
            user: PublicKeyCredentialUserEntity {
                id: bytes(&user["id"])?,
                name: Some(text(&user["name"]).into()),
                display_name: Some(text(&user["displayName"]).into()),
            },
            pub_cred_params: rows(&options["pubKeyCredParams"])
                .iter()
                .filter_map(|v| {
                    let alg = match v["alg"].as_i64()? {
                        -7 => COSEAlgorithm::ES256,
                        -257 => COSEAlgorithm::RS256,
                        _ => return None,
                    };
                    Some(PublicKeyCredentialParameters { alg })
                })
                .collect(),
            exclude_list: descriptors(&options["excludeCredentials"])?,
            user_verification_req: UserVerificationRequirement::Required,
            resident_key_req: ResidentKeyRequirement::Required,
            extensions: Default::default(),
            pin: None,
            use_ctap1_fallback: false,
        };
        let callback = move |result: authenticator::Result<authenticator::RegisterResult>| {
            let value = result
                .map_err(|_| FAILED.to_owned())
                .and_then(|mut result| {
                    result.att_obj.anonymize();
                    let id = result
                        .att_obj
                        .auth_data
                        .credential_data
                        .as_ref()
                        .ok_or(FAILED)?
                        .credential_id
                        .clone();
                    let attestation = serde_cbor::to_vec(&result.att_obj).map_err(|_| FAILED)?;
                    Ok((
                        id,
                        json!({
                            "attestationObject": B64.encode(attestation),
                            "transports": ["usb"],
                        }),
                    ))
                });
            let _ = complete.send(value);
        };
        service
            .register(
                timeout,
                args,
                status,
                StateCallback::new(Box::new(callback)),
            )
            .map_err(|_| FAILED)?;
    } else {
        let allow_list = descriptors(&options["allowCredentials"])?;
        let single = if let [one] = allow_list.as_slice() {
            Some(one.id.clone())
        } else {
            None
        };
        let args = SignArgs {
            client_data_hash: hash,
            origin,
            relying_party_id: rp,
            allow_list,
            user_verification_req: UserVerificationRequirement::Required,
            user_presence_req: true,
            extensions: Default::default(),
            pin: None,
            use_ctap1_fallback: false,
        };
        service
            .sign(
                timeout,
                args,
                status,
                StateCallback::new(Box::new(
                    move |result: authenticator::Result<authenticator::SignResult>| {
                        let value = result.map_err(|_| FAILED.to_owned()).and_then(|result| {
                            let a = result.assertion;
                            let id = a
                                .credentials
                                .map(|c| c.id)
                                .or_else(|| single.clone())
                                .ok_or(FAILED)?;
                            Ok((
                                id,
                                json!({
                                    "authenticatorData":B64.encode(a.auth_data.to_vec()),
                                    "signature":B64.encode(a.signature),
                                    "userHandle":a.user.map(|u|B64.encode(u.id)),
                                }),
                            ))
                        });
                        let _ = complete.send(value);
                    },
                )),
            )
            .map_err(|_| FAILED)?;
    }
    let started = std::time::Instant::now();
    loop {
        if updates.is_closed() || started.elapsed() > Duration::from_secs(65) {
            let _ = service.cancel();
            return Err(FAILED.into());
        }
        while let Ok(update) = messages.try_recv() {
            if updates.send_blocking(update).is_err() {
                let _ = service.cancel();
                return Err(FAILED.into());
            }
        }
        match reply.recv_timeout(Duration::from_millis(100)) {
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err(FAILED.into()),
            Ok(result) => {
                let (id, mut response) = result?;
                response["clientDataJSON"] = B64.encode(&data).into();
                let id = B64.encode(id);
                let mut payload = json!({
                    "challenge":start["challenge"],
                    "credential":{"id":id,"rawId":id,"type":"public-key","response":response,"extensions":{}},
                });
                if registration {
                    payload["label"] = json!("Cairn Desktop · USB")
                }
                return api.post(&format!("{root}/finish"), payload);
            }
        }
    }
}

impl Cairn {
    pub fn passkey(&mut self, operation: &'static str, w: &mut Window, cx: &mut Cx) {
        if self.busy {
            return;
        }
        let (updates, rx) = async_channel::bounded(8);
        let task = cx.spawn_in(w, async move |view, cx| {
            while let Ok(update) = rx.recv().await {
                let _ = view.update_in(cx, |s, w, c| {
                    let Some(ceremony) = s.ceremony.as_mut() else {
                        return;
                    };
                    ceremony.prompt = match update {
                        StatusUpdate::PinUvError(StatusPinUv::PinRequired(sender))
                        | StatusUpdate::PinUvError(StatusPinUv::InvalidPin(sender, _)) => {
                            Prompt::Pin(
                                sender,
                                c.new(|c| {
                                    InputState::new(w, c)
                                        .masked(true)
                                        .placeholder("Security key PIN")
                                }),
                            )
                        }
                        StatusUpdate::SelectResultNotice(sender, users) => {
                            Prompt::Choose(sender, users)
                        }
                        _ => Prompt::Touch,
                    };
                    c.notify()
                });
            }
        });
        self.ceremony = Some(Ceremony {
            prompt: Prompt::Touch,
            _updates: task,
        });
        self.request(
            w,
            cx,
            move |api| verify(&api, operation, updates),
            move |s, data, w, c| {
                s.ceremony = None;
                if operation == "login" {
                    s.accept(data, w, c)
                } else {
                    s.status = if operation == "register" {
                        "Passkey added."
                    } else {
                        "Identity confirmed."
                    }
                    .into()
                }
            },
        )
    }

    pub fn prompt_key(&self, ceremony: &Ceremony, cx: &mut Cx) -> Div {
        let mut panel = card(cx)
            .w(px(440.))
            .child(heading("USB security key"))
            .child(muted(cx, self.api.origin.origin().ascii_serialization()));
        match &ceremony.prompt {
            Prompt::Touch => panel = panel.child("Connect and touch your security key."),
            Prompt::Pin(sender, input) => {
                let sender = sender.clone();
                let pin = input.clone();
                panel = panel.child(Input::new(input)).child(button(
                    cx,
                    "verify-pin",
                    "Continue",
                    true,
                    move |s, _, c| {
                        let _ = sender.send(Pin::new(&pin.read(c).value()));
                        if let Some(key) = &mut s.ceremony {
                            key.prompt = Prompt::Touch
                        }
                    },
                ))
            }
            Prompt::Choose(sender, users) => {
                for (i, user) in users.iter().enumerate() {
                    let sender = sender.clone();
                    panel = panel.child(button(
                        cx,
                        format!("key-{i}"),
                        user.name.as_deref().unwrap_or("Select account"),
                        false,
                        move |_, _, _| {
                            let _ = sender.send(Some(i));
                        },
                    ))
                }
            }
        }
        panel = panel.child(button(cx, "cancel-key", "Cancel", false, |s, _, _| {
            s.ceremony = None;
            s.request_id += 1;
            s.busy = false;
        }));
        div()
            .flex()
            .size_full()
            .justify_center()
            .items_center()
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_data_binds_the_exact_origin_and_relying_party() {
        let origin = url::Url::parse("https://cairn.build").unwrap();
        let mut options = json!({"challenge":"YQ","rpId":"other.test"});
        assert!(client_data(&origin, false, &options).is_err());
        options["rpId"] = json!("cairn.build");
        let value: V =
            serde_json::from_slice(&client_data(&origin, false, &options).unwrap()).unwrap();
        assert_eq!(value["origin"], "https://cairn.build");
        assert_eq!(value["type"], "webauthn.get");
    }
}
