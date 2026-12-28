use crate::Result;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

// Existing receipts use the original fixture names for every board in each family.
pub(crate) fn pending_path(dir: &Path, esp: bool, serial: &str) -> PathBuf {
    let prefix = if esp { "c6" } else { "r2" };
    dir.join(format!("{prefix}-{serial}.pending"))
}

pub(super) fn absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

pub(super) enum Action {
    S3DualSnapshot,
    S3Dual([u8; 2]),
    S3Session {
        core: u8,
        steps: u8,
    },
    S3 {
        step: bool,
    },
    EspJtagInspect,
    Interactive(crate::debug::riscv::Access),
    Riscv(crate::debug::riscv::Policy),
    EspRomReset,
    R2Digest,
    R2Session(crate::debug::arm::Policy),
    C6 {
        step: bool,
    },
    R2 {
        reset: bool,
    },
    Program {
        esp: bool,
        instance: Uuid,
        fingerprint: String,
    },
}

pub(super) struct Reservation {
    directory: File,
    pending: PathBuf,
    report: PathBuf,
}

fn create(path: &Path, data: &Value) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    serde_json::to_writer(&mut file, data)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

impl Reservation {
    pub(super) fn begin(
        dir: &Path,
        run: Uuid,
        serial: &str,
        case_hash: &str,
        action: Action,
    ) -> Result<Self> {
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err("private receipt directory required".into());
        }
        let directory = File::open(dir)?;
        let (esp, operation) = match &action {
            Action::S3DualSnapshot => (true, "s3-dual-snapshot"),
            Action::S3Dual(_) => (true, "s3-dual"),
            Action::S3Session { .. } => (true, "s3-session"),
            Action::S3 { step } => (true, if *step { "step" } else { "s3-snapshot" }),
            Action::EspJtagInspect => (true, "esp-jtag-inspect"),
            Action::Interactive(_) => (true, "interactive"),
            Action::Riscv(_) => (true, "riscv-session"),
            Action::EspRomReset => (true, "rom-reset"),
            Action::R2Digest => (false, "r2-digest"),
            Action::R2Session(policy) => (false, policy.action()),
            Action::C6 { step } => (true, if *step { "step" } else { "read" }),
            Action::Program { esp, .. } => (*esp, "program"),
            Action::R2 { reset } => (false, crate::debug::arm::r2_op(*reset)),
        };
        let pending = pending_path(dir, esp, serial);
        let request = dir.join(format!("{run}.request"));
        let report = dir.join(format!("{run}.json"));
        if !absent(&report) || !absent(&pending) {
            return Err(
                "existing receipt or uncertain device state, reconcile before another window"
                    .into(),
            );
        }
        let record = json!({"run":run,"case_sha256":case_hash,"operation":operation,"step":operation=="step"});
        let record = match action {
            Action::R2Session(policy) if policy.edits != Default::default() => {
                let mut record = record;
                record["edits"] = json!(policy.edits);
                record
            }
            Action::Interactive(access) => {
                let mut record = record;
                record["access"] = json!(access);
                record
            }
            Action::Riscv(policy) => {
                let mut record = record;
                record["riscv"] = json!(policy);
                record
            }
            Action::S3Dual(steps) => {
                let mut record = record;
                record["steps"] = json!(steps);
                record
            }
            Action::S3Session { core, steps } => {
                let mut record = record;
                record["core"] = json!(core);
                record["steps"] = json!(steps);
                record
            }
            Action::Program {
                esp: _,
                instance,
                fingerprint,
            } => {
                let mut record = record;
                record["instance_id"] = json!(instance);
                record["fingerprint"] = json!(fingerprint);
                record["serial_sha256"] = json!(serial);
                record
            }
            _ => record,
        };
        create(&request, &record)?;
        fs::hard_link(request, &pending)?;
        directory.sync_all()?;
        Ok(Self {
            directory,
            pending,
            report,
        })
    }

    pub(super) fn progress(&self, index: usize, state: &str, value: &Value) -> Result<()> {
        let path = self.report.with_extension(format!("range-{index}-{state}"));
        create(&path, value)?;
        self.directory.sync_all()?;
        Ok(())
    }
    pub(super) fn finish(self, value: &Value) -> Result<()> {
        let temp = self.report.with_extension("partial");
        create(&temp, value)?;
        fs::hard_link(&temp, &self.report)?;
        self.directory.sync_all()?;
        fs::remove_file(temp)?;
        fs::remove_file(self.pending)?;
        self.directory.sync_all()?;
        Ok(())
    }
}
