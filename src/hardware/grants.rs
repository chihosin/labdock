use super::esp::rom::FlashRange;
use super::session_receipt::{Action, Reservation, absent};
use crate::debug::arm::Policy;
use crate::{Result, hex};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    pub grant: Uuid,
    pub serial_sha256: String,
    pub action: Operation,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Operation {
    RiscvDebug {
        access: crate::debug::riscv::Access,
    },
    RiscvSession {
        policy: crate::debug::riscv::Policy,
    },
    C3Step {},
    C3Session {},
    S3DualSnapshot {},
    S3Dual {
        steps: [u8; 2],
    },
    S3Session {
        core: u8,
        steps: u8,
    },
    S3Snapshot {
        core: u8,
    },
    S3Step {
        core: u8,
    },
    EspJtagInspect {
        target: C3OrS3,
    },
    EspRomReset {
        wake_target: Option<RomTarget>,
        #[serde(default)]
        address: u32,
        size: u32,
    },
    R2Reset {},
    R2Digest {
        #[serde(default)]
        standalone: bool,
        size: u32,
    },
    R2Inspect {},
    R2Session {
        #[serde(default)]
        edits: crate::debug::arm::Edits,
        #[serde(default)]
        from_halt: bool,
        #[serde(default)]
        hold_on_detach: bool,
    },
    R2SessionReset {
        #[serde(default)]
        edits: crate::debug::arm::Edits,
        #[serde(default)]
        from_halt: bool,
    },
    R2Program {
        #[serde(default)]
        replace_bootloader: bool,
        address: u32,
        size: u32,
        sha256: String,
        previous_sha256: String,
        public_key_der_hex: Option<String>,
    },
    EspRanges {
        target: RomTarget,
        #[serde(default)]
        wake: bool,
        ranges: Vec<FlashRange>,
    },
    EspProgram {
        target: C3OrS3,
        #[serde(default)]
        c3_wake: bool,
        #[serde(default)]
        wake: bool,
        previous_md5: String,
        address: u32,
        size: u32,
        sha256: String,
    },
    C6Program {
        #[serde(default)]
        c6_wake: bool,
        previous_md5: String,
        address: u32,
        size: u32,
        sha256: String,
    },
    C6Program35Sectors {
        #[serde(default)]
        rewrite_matching: bool,
    },
    C6Session {
        count: u32,
        watch: [u32; 4],
    },
    C6Step {
        count: u32,
        watch: [u32; 4],
    },
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum C3OrS3 {
    Esp32c3,
    Esp32s3,
}
impl C3OrS3 {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Esp32c3 => "esp32c3",
            Self::Esp32s3 => "esp32s3",
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RomTarget {
    Esp32c3,
    Esp32c6,
    Esp32s3,
}
impl RomTarget {
    fn name(&self) -> &'static str {
        match self {
            Self::Esp32c3 => "esp32c3",
            Self::Esp32c6 => "esp32c6",
            Self::Esp32s3 => "esp32s3",
        }
    }
}
impl FlashRange {
    fn image(&self, target: &RomTarget) -> Image<'_> {
        Image {
            target: target.name(),
            address: self.address,
            size: self.size,
            sha256: &self.sha256,
            previous_md5: Some(&self.previous_md5),
            rewrite: false,
        }
    }
}
pub struct Image<'a> {
    target: &'static str,
    pub address: u32,
    pub size: u32,
    pub sha256: &'a str,
    pub previous_md5: Option<&'a str>,
    pub rewrite: bool,
}
impl Image<'_> {
    pub fn esp(&self) -> bool {
        self.target != "nrf54l15"
    }
    pub fn purpose(&self) -> &'static str {
        if matches!(self.target, "esp32s3" | "esp32c3") {
            "managed_esp"
        } else if self.esp() {
            "managed_c6"
        } else {
            "managed_r2"
        }
    }
    pub fn target(&self) -> &'static str {
        self.target
    }
    pub fn file(&self) -> Value {
        json!({"format":"bin","address":self.address,"size":self.size,"sha256":self.sha256})
    }
}
impl Operation {
    pub fn independent_jtag(&self) -> bool {
        matches!(
            self,
            Self::RiscvDebug { .. }
                | Self::RiscvSession { .. }
                | Self::S3DualSnapshot {}
                | Self::EspJtagInspect { .. }
                | Self::C6Session { .. }
                | Self::C6Step { .. }
        )
    }
    pub fn wake_target(&self) -> Option<&'static str> {
        match self {
            Self::EspRomReset { wake_target, .. } => wake_target.as_ref().map(RomTarget::name),
            Self::EspProgram {
                target, wake: true, ..
            } => Some(target.name()),
            Self::EspRanges {
                target, wake: true, ..
            } => Some(target.name()),
            Self::C6Program { c6_wake: true, .. } => Some("esp32c6"),
            Self::EspProgram {
                target: C3OrS3::Esp32c3,
                c3_wake: true,
                ..
            } => Some("esp32c3"),
            _ => None,
        }
    }

    pub fn session_policy(&self) -> Option<Policy> {
        match *self {
            Self::R2Session {
                edits,
                from_halt,
                hold_on_detach,
            } => Some(Policy {
                edits,
                from_halt,
                hold_on_detach,
                reset_on_detach: false,
            }),
            Self::R2SessionReset { from_halt, edits } => Some(Policy {
                edits,
                from_halt,
                hold_on_detach: false,
                reset_on_detach: true,
            }),
            _ => None,
        }
    }
    pub fn images(&self) -> Vec<Image<'_>> {
        match self {
            Self::EspRanges { target, ranges, .. } => {
                ranges.iter().map(|r| r.image(target)).collect()
            }
            _ => self.image().into_iter().collect(),
        }
    }
    pub fn image(&self) -> Option<Image<'_>> {
        Some(match self {
            Self::EspRanges { target, ranges, .. } => ranges.first()?.image(target),
            Self::C6Program35Sectors { rewrite_matching } => Image {
                target: "esp32c6",
                address: 0,
                size: crate::image::esp::C6_FIXTURE_SIZE as u32,
                sha256: crate::image::esp::C6_FIXTURE_SHA256,
                previous_md5: None,
                rewrite: *rewrite_matching,
            },
            Self::EspProgram {
                previous_md5,
                address,
                size,
                sha256,
                ..
            }
            | Self::C6Program {
                previous_md5,
                address,
                size,
                sha256,
                ..
            } => Image {
                address: *address,
                size: *size,
                sha256,
                target: match self {
                    Self::EspProgram { target, .. } => target.name(),
                    _ => "esp32c6",
                },
                previous_md5: Some(previous_md5),
                rewrite: false,
            },
            Self::R2Program {
                address,
                size,
                sha256,
                ..
            } => Image {
                address: *address,
                size: *size,
                sha256,
                target: "nrf54l15",
                previous_md5: None,
                rewrite: false,
            },
            _ => return None,
        })
    }
    pub fn authentic(&self, image: &[u8]) -> bool {
        match self {
            Self::R2Program {
                address: 0x20000,
                public_key_der_hex,
                ..
            } => match public_key_der_hex {
                Some(key) => crate::image::mcuboot::authenticated(image, key),
                None => {
                    crate::image::mcuboot::verified_tlv(image).is_some_and(|tlv| tlv.len() == 40)
                }
            },
            _ => true,
        }
    }
    fn valid(&self) -> bool {
        if let Self::EspRanges { ranges, .. } = self {
            let mut end = 0;
            return (2..=16).contains(&ranges.len())
                && ranges.iter().all(|r| {
                    let Some(next) = r.address.checked_add(r.size) else {
                        return false;
                    };
                    let valid = r.address >= end
                        && next <= 0x400000
                        && r.size > 0
                        && r.address.is_multiple_of(4096)
                        && r.size.is_multiple_of(4096)
                        && r.sha256.len() == 64
                        && r.previous_md5.len() == 32
                        && r.sha256
                            .bytes()
                            .chain(r.previous_md5.bytes())
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
                    end = next;
                    valid
                });
        }
        if let Some(policy) = self.session_policy() {
            return policy.edits.valid();
        }
        if matches!(
            self,
            Self::EspProgram {
                target: C3OrS3::Esp32s3,
                c3_wake: true,
                ..
            }
        ) {
            return false;
        }
        if let Self::S3Dual { steps } = self {
            return steps.iter().all(|n| *n <= 16);
        }
        if let Self::S3Session { core, steps } = self {
            return *core < 2 && (1..=16).contains(steps);
        }
        if let Self::S3Snapshot { core } | Self::S3Step { core } = self {
            return *core < 2;
        }
        if let Self::R2Program {
            address,
            public_key_der_hex: Some(key),
            ..
        } = self
            && (*address != 0x20000
                || !matches!(key.len(), 88 | 182)
                || !key.bytes().all(|v| v.is_ascii_hexdigit()))
        {
            return false;
        }
        if let Self::RiscvDebug { access } = self {
            return access.valid();
        }
        if let Self::RiscvSession { policy } = self {
            return policy.valid();
        }
        if let Self::EspRomReset { address, size, .. } = self {
            return (4096..=0x400000).contains(size)
                && size.is_multiple_of(4096)
                && address.is_multiple_of(4096)
                && *address <= 0x400000 - *size;
        }
        if let Self::R2Digest { size, standalone } = self {
            return crate::image::rram_extent(*standalone, *size);
        }
        if let Self::R2Program {
            replace_bootloader,
            address,
            ..
        } = self
            && *replace_bootloader != (*address == 0)
        {
            return false;
        }
        let Some(image) = self.image() else {
            return true;
        };
        let hash = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        let a = image.address;
        let Some(end) = a.checked_add(image.size) else {
            return false;
        };
        image.size != 0
            && hash(image.sha256)
            && if let Self::R2Program {
                previous_sha256, ..
            } = self
            {
                hash(previous_sha256) && crate::image::rram_write_extent(a, image.size)
            } else {
                a.is_multiple_of(4096)
                    && end <= 0x400000
                    && image.previous_md5.is_none_or(|d| {
                        d.len() == 32
                            && d.bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                            && image.size.is_multiple_of(4096)
                    })
            }
    }
    fn esp(&self) -> bool {
        !matches!(
            self,
            Self::R2Digest { .. }
                | Self::R2SessionReset { .. }
                | Self::R2Reset {}
                | Self::R2Inspect {}
                | Self::R2Session { .. }
                | Self::R2Program { .. }
        )
    }
}

pub(crate) struct Grants {
    entries: BTreeMap<String, Grant>,
    root: PathBuf,
    digest: String,
}

impl Grants {
    pub fn load(file: &Path, published: Option<&[String]>) -> Result<Self> {
        let root = file.parent().ok_or("missing state directory")?.to_owned();
        let meta = root.symlink_metadata()?;
        let f = file.symlink_metadata()?;
        if !meta.is_dir()
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
            || !f.is_file()
            || f.len() > 32768
            || f.uid() != meta.uid()
            || f.mode() & 0o077 != 0
        {
            return Err("private grant directory and file required".into());
        }
        let bytes = fs::read(file)?;
        let entries: BTreeMap<String, Grant> = serde_json::from_slice(&bytes)?;
        let mut ids = std::collections::HashSet::new();
        if entries.is_empty()
            || entries.iter().any(|(id, g)| {
                !crate::registry::valid_serial_id(id)
                    || published.is_some_and(|ids| !ids.contains(id))
                    || !g.action.valid()
                    || g.grant.is_nil()
                    || !ids.insert(g.grant)
                    || g.serial_sha256.len() != 64
                    || !g.serial_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err("invalid grant binding".into());
        }
        Ok(Self {
            entries,
            root,
            digest: hex(&Sha256::digest(&bytes)),
        })
    }

    pub fn monitor(path: &Path) -> Self {
        Self {
            entries: BTreeMap::new(),
            root: path.to_owned(),
            digest: String::new(),
        }
    }
    pub fn debug(&self) -> bool {
        self.entries.values().any(|g| g.action.image().is_none())
    }

    pub fn programming(&self) -> bool {
        self.entries.values().any(|g| g.action.image().is_some())
    }

    pub fn get(&self, board: &str) -> Option<&Grant> {
        self.entries.get(board)
    }

    pub fn pending(&self, g: &Grant) -> bool {
        self.board_pending(g.action.esp(), &g.serial_sha256)
    }

    pub fn board_pending(&self, esp: bool, digest: &str) -> bool {
        !absent(&super::pending_path(&self.root, esp, digest))
    }

    pub fn available(&self, g: &Grant) -> bool {
        !self.pending(g)
            && absent(&self.root.join(format!("{}.request", g.grant)))
            && absent(&self.root.join(format!("{}.json", g.grant)))
    }

    pub(super) fn reserve_program(
        &self,
        g: &Grant,
        instance: Uuid,
        fingerprint: &str,
    ) -> Result<Reservation> {
        if g.action.image().is_none() {
            return Err("no program grant".into());
        }
        Reservation::begin(
            &self.root,
            g.grant,
            &g.serial_sha256,
            &self.digest,
            Action::Program {
                esp: g.action.esp(),
                instance,
                fingerprint: fingerprint.to_owned(),
            },
        )
    }

    pub(super) fn reserve(&self, g: &Grant) -> Result<Reservation> {
        let action = match g.action {
            Operation::RiscvDebug { access } => Action::Interactive(access),
            Operation::RiscvSession { policy } => Action::Riscv(policy),
            Operation::C3Step {} | Operation::C3Session {} => Action::C6 { step: true },
            Operation::S3DualSnapshot {} => Action::S3DualSnapshot,
            Operation::S3Dual { steps } => Action::S3Dual(steps),
            Operation::S3Session { core, steps } => Action::S3Session { core, steps },
            Operation::S3Step { .. } => Action::S3 { step: true },
            Operation::S3Snapshot { .. } => Action::S3 { step: false },
            Operation::EspJtagInspect { .. } => Action::EspJtagInspect,
            Operation::EspRomReset { .. } => Action::EspRomReset,
            Operation::R2Digest { .. } => Action::R2Digest,
            Operation::R2Reset {} => Action::R2 { reset: true },
            Operation::R2Session { .. } | Operation::R2SessionReset { .. } => {
                Action::R2Session(g.action.session_policy().unwrap())
            }
            Operation::R2Inspect {} => Action::R2 { reset: false },
            Operation::C6Session { .. } | Operation::C6Step { .. } => Action::C6 { step: true },
            Operation::EspRanges { .. }
            | Operation::EspProgram { .. }
            | Operation::C6Program { .. }
            | Operation::R2Program { .. }
            | Operation::C6Program35Sectors { .. } => return Err("missing task metadata".into()),
        };
        Reservation::begin(&self.root, g.grant, &g.serial_sha256, &self.digest, action)
    }
}

impl Grant {
    pub fn descriptor(&self, board: &str, esp: bool, digest: &str) -> Option<Value> {
        if digest != self.serial_sha256 {
            return None;
        }
        let (target, operation) = match (&self.action, esp) {
            (Operation::RiscvDebug { access }, true) => (access.target.name(), "interactive"),
            (Operation::RiscvSession { policy }, true) => (policy.name(), "session"),
            (Operation::C3Session {}, true) => ("esp32c3", "session"),
            (Operation::C3Step {}, true) => ("esp32c3", "step"),
            (Operation::S3DualSnapshot {}, true) => ("esp32s3", "dual-snapshot"),
            (Operation::S3Dual { .. }, true) => ("esp32s3", "dual"),
            (Operation::S3Session { .. }, true) => ("esp32s3", "session"),
            (Operation::S3Snapshot { .. }, true) => ("esp32s3", "snapshot"),
            (Operation::S3Step { .. }, true) => ("esp32s3", "step"),
            (Operation::EspJtagInspect { target }, true) => (target.name(), "inspect"),
            (Operation::EspRomReset { .. }, true) => ("esp", "rom-reset"),
            (Operation::R2Digest { .. }, false) => ("nrf54l15", "digest"),
            (Operation::R2Reset {}, false) => ("nrf54l15", "reset"),
            (Operation::R2Session { .. } | Operation::R2SessionReset { .. }, false) => {
                ("nrf54l15", self.action.session_policy()?.action())
            }
            (Operation::R2Inspect {}, false) => ("nrf54l15", "inspect"),
            (Operation::C6Session { .. }, true) => ("esp32c6", "session"),
            (Operation::C6Step { .. }, true) => ("esp32c6", "step"),
            _ => return None,
        };
        let id = format!(
            "{}-{}",
            if esp { "jtag" } else { "probe" },
            board.strip_prefix("serial-")?
        );
        let mut result = json!({"id":id,"identity":id,"kind":"probe","strong_identity":true,"name":target,
        "path":format!("usb:{board}"),"board":board,"target":target,"grant":self.grant,
        "alias":"","state":"online","capabilities":[operation]});
        if let Operation::S3Snapshot { core } | Operation::S3Step { core } = self.action {
            result["core"] = json!(core);
        }
        if let Operation::S3Dual { steps } = self.action {
            result["steps"] = json!(steps);
        }
        if let Operation::S3Session { core, steps } = self.action {
            result["core"] = json!(core);
            result["steps"] = json!(steps);
        }
        if let Some(p) = self.action.session_policy()
            && p.edits != Default::default()
        {
            result["edits"] = json!(p.edits);
        }
        if let Operation::RiscvDebug { access } = self.action {
            result["access"] = json!(access);
        }
        if let Operation::RiscvSession { policy } = self.action {
            result["riscv"] = json!(policy);
        }
        if let Operation::R2Digest { standalone, size } = self.action {
            result["address"] = json!(if standalone { 0 } else { 0x20000 });
            result["size"] = json!(size);
        }
        if let Operation::EspRomReset { address, size, .. } = self.action {
            if let Some(chip) = self.action.wake_target() {
                result["wake_target"] = json!(chip);
            }
            result["address"] = json!(address);
            result["size"] = json!(size);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    #[test]
    fn lost_reply_cannot_repeat_after_restart() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let path = root.join("grants.json");
        let board = "serial-0123456789abcdef0123";
        let digest = "1".repeat(64);
        let published = [board.to_owned()];
        let mut value = json!({board:{"grant":Uuid::new_v4(),"serial_sha256":digest,"action":{"type":"c6_step","watch":[0,0,0,0],"count":1}}});
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        fs::write(&path, value.to_string()).unwrap();
        assert!(Grants::load(&path, Some(&[])).is_err());
        let load = || Grants::load(&path, Some(&published)).unwrap();
        let grants = load();
        let g = grants.get(board).unwrap();
        assert!(matches!(
            g.action,
            Operation::C6Step {
                count: 1,
                watch: [0, 0, 0, 0]
            }
        ));
        assert!(g.descriptor(board, false, &digest).is_none());
        assert!(g.descriptor(board, true, "wrong").is_none());
        assert_eq!(
            g.descriptor(board, true, &digest).unwrap()["capabilities"],
            json!(["step"])
        );
        for ext in ["json", "request"] {
            let marker = root.join(format!("{}.{ext}", g.grant));
            std::os::unix::fs::symlink("absent", &marker).unwrap();
            assert!(!load().available(g));
            assert!(load().reserve(g).is_err());
            fs::remove_file(marker).unwrap();
        }
        let held = grants.reserve(g).unwrap();
        assert!(load().pending(g));
        assert!(load().board_pending(true, &digest));
        let monitor = Grants::monitor(&root);
        assert!(monitor.board_pending(true, &digest));
        assert!(!monitor.debug());
        assert!(load().debug());
        assert!(!load().board_pending(false, &digest));
        assert!(load().reserve(g).is_err());
        held.finish(&json!({"released":true})).unwrap();
        assert!(!load().pending(g));
        assert!(!load().available(g));
        assert!(load().reserve(g).is_err());
        value[board]["grant"] = json!(Uuid::new_v4());
        fs::write(&path, value.to_string()).unwrap();
        let next = load();
        drop(next.reserve(next.get(board).unwrap()).unwrap());
        assert!(load().pending(g));
        assert!(!load().programming());
        value[board]["action"]["type"] = json!("c6_session");
        fs::write(&path, value.to_string()).unwrap();
        let session = load();
        let gdb = session.get(board).unwrap();
        assert!(matches!(
            gdb.action,
            Operation::C6Session {
                count: 1,
                watch: [0, 0, 0, 0]
            }
        ));
        assert_eq!(
            gdb.descriptor(board, true, &digest).unwrap()["capabilities"],
            json!(["session"])
        );
        assert!(session.reserve(gdb).is_err());
        value[board]["action"] = json!({"type":"c6_program35_sectors"});
        fs::write(&path, value.to_string()).unwrap();
        assert!(load().programming());
        assert!(matches!(
            load().get(board).unwrap().action,
            Operation::C6Program35Sectors {
                rewrite_matching: false
            }
        ));
        value[board]["action"]["rewrite_matching"] = json!(true);
        fs::write(&path, value.to_string()).unwrap();
        assert!(matches!(
            load().get(board).unwrap().action,
            Operation::C6Program35Sectors {
                rewrite_matching: true
            }
        ));
        assert!(!load().available(load().get(board).unwrap()));
        let journal = load();
        assert!(
            journal
                .reserve_program(journal.get(board).unwrap(), Uuid::new_v4(), "blocked")
                .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
#[test]
fn grants_bind_program_range_and_digest() {
    for (name, address, size, ok) in [
        ("r2_program", 0xec000u32, 16, true),
        ("r2_program", 0x20000, 256, true),
        ("r2_program", 0x1000, 16, false),
        ("r2_program", 0xefff0, 32, false),
        ("r2_program", 0x110000, 16, false),
        ("r2_program", 0xf0000, 16, false),
        ("r2_program", 0xfffffff0, 16, false),
        ("c6_program", 0x10000, 4096, true),
        ("c6_program", 1, 4096, false),
        ("c6_program", 0, 4095, false),
        ("c6_program", 0x400000, 4096, false),
        ("c6_program", 0, 0, false),
    ] {
        let mut value = json!({"type":name,"address":address,"size":size,"sha256":"a".repeat(64)});
        if name == "r2_program" {
            value["previous_sha256"] = json!("b".repeat(64))
        } else {
            value["previous_md5"] = json!("c".repeat(32))
        }
        let op: Operation = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(op.valid(), ok);
        let image = op.image().unwrap();
        assert!(!image.rewrite);
        assert_eq!(image.file()["size"], size);
        assert_eq!(image.esp(), name == "c6_program");
        assert_eq!(
            image.purpose(),
            if image.esp() {
                "managed_c6"
            } else {
                "managed_r2"
            }
        );
        assert_eq!(
            image.target(),
            if image.esp() { "esp32c6" } else { "nrf54l15" }
        );
        value["sha256"] = json!("?");
        assert!(!serde_json::from_value::<Operation>(value).unwrap().valid());
    }
}

#[test]
fn reset_grants_reject_unrecognized_constraints() {
    for kind in ["r2_reset", "r2_inspect", "r2_session_reset"] {
        assert!(serde_json::from_value::<Operation>(json!({"type":kind})).is_ok());
        assert!(
            serde_json::from_value::<Operation>(json!({"type":kind,"only_if_idle":true})).is_err()
        );
    }
}

#[test]
fn r2_signed_application_requires_explicit_key() {
    let mut v = json!({"type":"r2_program","size":0x8a0,"address":0x20000,"sha256":"a".repeat(64),"previous_sha256":"b".repeat(64)});
    let decode = |v: &Value| serde_json::from_value::<Operation>(v.clone()).unwrap();
    let mut app = vec![0u8; 0x810];
    app[..4].copy_from_slice(&0x96f3b83du32.to_le_bytes());
    app[9] = 8;
    app[12] = 16;
    app.extend([7, 0x69, 144, 0, 16, 0, 32, 0]);
    app.extend([1; 32]);
    app.extend([1, 0, 32, 0]);
    app.extend([2; 32]);
    app.extend([0x24, 0, 64, 0]);
    app.extend([3; 64]);
    assert!(!decode(&v).authentic(&app));
    v["public_key_der_hex"] = json!("unknown");
    assert!(!decode(&v).valid());
    v["public_key_der_hex"] = json!("a".repeat(88));
    assert!(decode(&v).valid());
    assert!(!decode(&v).authentic(&app));
}

#[test]
fn rom_reset_has_explicit_scope() {
    for (size, valid) in [(0, false), (4095, false), (4096, true), (0x400001, false)] {
        let g:Grant=serde_json::from_value(json!({"grant":Uuid::new_v4(),"serial_sha256":"a".repeat(64),"action":{"type":"esp_rom_reset","size":size}})).unwrap();
        assert_eq!(g.action.valid(), valid);
        let d = g.descriptor("serial-test", true, &g.serial_sha256).unwrap();
        assert_eq!(d["capabilities"], json!(["rom-reset"]));
        assert!(
            g.descriptor("serial-test", false, &g.serial_sha256)
                .is_none()
        );
    }
}

#[test]
fn managed_esp_grant_pins_target_and_prior_digest() {
    for target in ["esp32s3", "esp32c3"] {
        let mut v = json!({"type":"esp_program","target":target,"address":0,"size":4096,"sha256":"a".repeat(64),"previous_md5":"a".repeat(32)});
        let op: Operation = serde_json::from_value(v.clone()).unwrap();
        assert!(op.valid());
        let image = op.image().unwrap();
        assert_eq!(image.target(), target);
        assert_eq!(image.purpose(), "managed_esp");
        v["target"] = json!("esp32s2");
        assert!(serde_json::from_value::<Operation>(v).is_err());
    }
}

#[test]
fn s3_session_requires_one_core_and_bounded_step_budget() {
    let digest = "a".repeat(64);
    for (core, steps, allowed) in [
        (0, 1, true),
        (1, 16, true),
        (2, 1, false),
        (1, 0, false),
        (0, 17, false),
    ] {
        let g: Grant =
            serde_json::from_value(json!({"grant":Uuid::new_v4(),"serial_sha256":digest,
            "action":{"type":"s3_session","core":core,"steps":steps}}))
            .unwrap();
        assert_eq!(g.action.valid(), allowed);
        if allowed {
            let inventory = g.descriptor("serial-test", true, &digest).unwrap();
            assert_eq!(inventory["core"], core);
            assert_eq!(inventory["steps"], steps);
            assert_eq!(inventory["capabilities"], json!(["session"]));
            assert!(g.descriptor("serial-test", false, &digest).is_none());
        }
    }
}

#[test]
fn legacy_c3_wake_flag_cannot_authorize_s3() {
    let mut value = json!({"type":"esp_program","target":"esp32c3","address":0,"size":4096,"sha256":"a".repeat(64),"previous_md5":"b".repeat(32),"c3_wake":true});
    let wake: Operation = serde_json::from_value(value.clone()).unwrap();
    assert!(wake.valid());
    value["target"] = json!("esp32s3");
    assert!(
        !serde_json::from_value::<Operation>(value.clone())
            .unwrap()
            .valid()
    );
    value.as_object_mut().unwrap().remove("c3_wake");
    let plain: Operation = serde_json::from_value(value.clone()).unwrap();
    assert!(plain.valid() && plain.wake_target().is_none());
    value["wake"] = json!(true);
    let wake: Operation = serde_json::from_value(value).unwrap();
    assert!(wake.valid());
    assert_eq!(wake.wake_target(), Some("esp32s3"));
}

#[test]
fn general_riscv_grant_publishes_only_valid_program_and_ram_ranges() {
    for (target, addr) in [("esp32c3", 0x3fc81000u32), ("esp32c6", 0x40808000)] {
        let mut policy =
            json!({"target":target,"breakpoint":0x42004002,"address":addr,"words":16,"steps":3});
        let decode = |v: &Value| {
            serde_json::from_value::<Grant>(json!({"grant":Uuid::new_v4(),"serial_sha256":"a".repeat(64),"action":{"type":"riscv_session","policy":v}})).unwrap()
        };
        let g = decode(&policy);
        assert!(g.action.valid());
        let d = g.descriptor("serial-test", true, &g.serial_sha256).unwrap();
        assert_eq!(d["target"], target);
        assert_eq!(d["riscv"], policy);
        for (k, v) in [
            ("breakpoint", 0x42004001u32),
            ("words", 65),
            ("steps", 17),
            ("address", addr + 1),
            ("address", 0x60000000),
            ("address", 0xfffffffc),
        ] {
            let mut bad = policy.clone();
            bad[k] = json!(v);
            assert!(!decode(&bad).action.valid());
        }
        policy["target"] = json!(if target == "esp32c3" {
            "esp32c6"
        } else {
            "esp32c3"
        });
        assert!(!decode(&policy).action.valid());
    }
}
#[test]
fn rom_preimage_binds_nonzero_sector_range() {
    for (a, ok) in [
        (0x3ff000u32, true),
        (1, false),
        (0x400000, false),
        (0xfffff000, false),
    ] {
        let g:Grant=serde_json::from_value(json!({"grant":Uuid::new_v4(),"serial_sha256":"a".repeat(64),"action":{"type":"esp_rom_reset","address":a,"size":4096}})).unwrap();
        assert_eq!(g.action.valid(), ok);
        if ok {
            let d = g.descriptor("serial-test", true, &g.serial_sha256).unwrap();
            assert_eq!(d["address"], a);
            assert_eq!(d["size"], 4096);
        }
    }
}

#[test]
fn interactive_does_not_inherit_write_access_or_allow_peripherals() {
    use crate::debug::riscv::Op;
    let decode = |access: Value| {
        serde_json::from_value::<Grant>(json!({"grant":Uuid::new_v4(),"serial_sha256":"a".repeat(64),"action":{"type":"riscv_debug","access":access}})).unwrap()
    };
    let g = decode(json!({"target":"esp32c3"}));
    assert_eq!(
        g.descriptor("serial-test", true, &g.serial_sha256).unwrap()["capabilities"],
        json!(["interactive"])
    );
    let Operation::RiscvDebug { access } = g.action else {
        panic!()
    };
    assert!(!access.allows(
        &Op::Register {
            index: 10,
            value: 0
        },
        false
    ));
    assert!(!access.allows(
        &Op::Write {
            address: 0x3fc80000,
            bytes: vec![1]
        },
        false
    ));
    assert!(access.allows(
        &Op::Read {
            address: 0x3fc80000,
            length: 4096
        },
        false
    ));
    assert!(!access.allows(
        &Op::Read {
            address: 0x3fc80000,
            length: 4096
        },
        true
    ));
    for (address, valid) in [
        (0x40800000u32, true),
        (0x3fc80000, false),
        (0x4087fffc, false),
        (0x60000000, false),
        (0xfffffffc, false),
    ] {
        assert_eq!(
            decode(json!({"target":"esp32c6","write":{"address":address,"length":8}}))
                .action
                .valid(),
            valid
        );
    }
}

#[test]
fn arm_edits_require_a_private_ram_region_and_exclude_control_registers() {
    use crate::debug::arm::Command;
    for address in [
        0x1000u32,
        0x20000001,
        0x2003fffc,
        0xe000edf0,
        0xffff_fffc,
        0x20000000,
        0x20000060,
    ] {
        let op:Operation=serde_json::from_value(json!({"type":"r2_session","edits":{"registers":true,"write":{"address":address,"length":8}}})).unwrap();
        assert_eq!(op.valid(), address == 0x20000060);
        let edits = op.session_policy().unwrap().edits;
        assert!(!edits.permits(&Command::Write {
            address: address + 3,
            bytes: vec![1; 6]
        }));
        for index in 0..=16 {
            assert_eq!(
                edits.permits(&Command::Register { index, value: 1 }),
                index <= 12
            );
        }
    }
}

#[test]
fn rom_wake_requires_an_explicit_matching_grant() {
    let parse = |value| serde_json::from_value::<Operation>(value).unwrap();
    let mut digest = json!({"type":"esp_rom_reset","size":4096});
    assert!(parse(digest.clone()).wake_target().is_none());
    for chip in ["esp32c3", "esp32c6", "esp32s3"] {
        digest["wake_target"] = json!(chip);
        let action = parse(digest.clone());
        assert!(action.valid());
        assert_eq!(action.wake_target(), Some(chip));
    }
    digest["wake_target"] = json!("unknown");
    assert!(serde_json::from_value::<Operation>(digest).is_err());
    let mut program = json!({"type":"c6_program","address":0,"size":4096,"sha256":"a".repeat(64),"previous_md5":"b".repeat(32)});
    assert!(parse(program.clone()).wake_target().is_none());
    program["c6_wake"] = json!(true);
    let action = parse(program.clone());
    assert!(action.valid());
    assert_eq!(action.wake_target(), Some("esp32c6"));
    program["type"] = json!("esp_program");
    program["target"] = json!("esp32c3");
    assert!(serde_json::from_value::<Operation>(program).is_err());
}

#[test]
fn explicit_ranges_must_be_ordered_sector_aligned_and_disjoint() {
    let range = |address| json!({"address":address,"size":4096,"sha256":"a".repeat(64),"previous_md5":"b".repeat(32)});
    for (addresses, expected) in [
        (vec![0, 32768, 65536], true),
        (vec![0], false),
        (vec![0, 0], false),
        (vec![4096, 0], false),
        (vec![0, 4097], false),
        (vec![0, u32::MAX], false),
    ] {
        let action:Operation=serde_json::from_value(json!({"type":"esp_ranges","target":"esp32c3","ranges":addresses.into_iter().map(range).collect::<Vec<_>>()})).unwrap();
        assert_eq!(action.valid(), expected);
    }
}

#[test]
fn dual_grant_is_exclusive_and_has_two_bounded_budgets() {
    let digest = "a".repeat(64);
    for steps in [[0, 0], [1, 0], [16, 16], [17, 1], [1, 17]] {
        let g = Grant {
            grant: Uuid::new_v4(),
            serial_sha256: digest.clone(),
            action: Operation::S3Dual { steps },
        };
        assert_eq!(g.action.valid(), steps.iter().all(|v| *v <= 16));
        assert!(!g.action.independent_jtag());
        assert!(g.descriptor("serial-test", false, &digest).is_none());
        let inv = g.descriptor("serial-test", true, &digest).unwrap();
        assert_eq!(inv["steps"], json!(steps));
        assert_eq!(inv["capabilities"], json!(["dual"]));
        assert!(inv.get("core").is_none());
    }
    for invalid in [
        json!({"type":"s3_dual","steps":[0]}),
        json!({"type":"s3_dual","steps":[1,1],"core":1}),
    ] {
        assert!(serde_json::from_value::<Operation>(invalid).is_err());
    }
}

#[test]
fn standalone_requires_explicit_boot_replacement() {
    let v = json!({"type":"r2_program","address":0,"size":32768,"sha256":"a".repeat(64),"previous_sha256":"b".repeat(64)});
    let valid = |x| serde_json::from_value::<Operation>(x).is_ok_and(|o| o.valid());
    assert!(!valid(v.clone()));
    let mut direct = v;
    direct["replace_bootloader"] = json!(true);
    assert!(valid(direct.clone()));
    for (k, val) in [
        ("address", json!(0x20000)),
        ("size", json!(65552)),
        ("size", json!(17)),
        ("public_key_der_hex", json!("1".repeat(88))),
    ] {
        let mut bad = direct.clone();
        bad[k] = val;
        assert!(!valid(bad));
    }
}
