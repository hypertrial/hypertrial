//! Capture the next exact provider body under owner-controlled state. This port
//! has no credential, provider transport or method capable of making a call.
use crate::{ModelSetup, commands, model::to_request};
use hypertrial_contracts::{Cost, Digest};
use hypertrial_model::{encode_claude, encode_openai};
use hypertrial_orchestration::ports::{
    ModelCallError, ModelCalls, ModelIdentity, ModelProvider, ModelReply, ModelRequest,
};
use std::{
    fs::{self, DirBuilder},
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

const LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct PrepareModels {
    identity: ModelIdentity,
    state: PathBuf,
    target: String,
}
impl PrepareModels {
    pub(super) fn new(setup: &ModelSetup<'_>) -> Result<Self, String> {
        Ok(Self {
            identity: commands::identity_of(setup)?,
            state: setup.state.to_path_buf(),
            target: setup.target.to_owned(),
        })
    }
    fn prepare(&self, request: &ModelRequest) -> Result<(), Box<dyn std::error::Error>> {
        let built = to_request(request, &self.identity.model, "1970-01-01T00:00:00Z")?;
        built.validate()?;
        // Keep existing declared-source policy as an additional guard.
        crate::model::allow_rule()
            .check(&built.inclusions())
            .map_err(|_| "source not allowed")?;
        let body = match self.identity.provider {
            ModelProvider::Anthropic => encode_claude(&built)?,
            ModelProvider::OpenAi => encode_openai(&built)?,
        };
        if body.len() > LIMIT {
            return Err("encoded request too large".into());
        }
        let digest = Digest::of_bytes(&body);
        let model = Digest::of_bytes(self.identity.model.as_str().as_bytes());
        let mut dir = self.state.clone();
        for component in [
            "transfer-prepared",
            &self.target,
            self.identity.provider.name(),
            &model.to_string(),
        ] {
            dir.push(component);
            ensure_private_directory(&dir)?;
        }
        let path = dir.join(format!("{digest}.json"));
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.write_all(&body)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => fs::File::open(&dir)?.sync_all()?,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let m = path.symlink_metadata()?;
                if !m.is_file()
                    || m.len() != body.len() as u64
                    || m.permissions().mode() & 0o077 != 0
                    || fs::read(&path)? != body
                {
                    return Err("existing prepared request is invalid".into());
                }
            }
            Err(e) => return Err(e.error.into()),
        }
        Ok(())
    }
}
fn ensure_private_directory(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => fs::File::open(path.parent().ok_or("missing parent")?)?.sync_all()?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("unsafe preparation directory".into());
    }
    Ok(())
}
impl ModelCalls for PrepareModels {
    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }
    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        let reason = match self.prepare(request) {
            Ok(()) => "request prepared locally for owner review",
            Err(_) => "request preparation failed",
        };
        Err(ModelCallError::NotSent {
            call: request.call.clone(),
            reason,
        })
    }
    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        Err(ModelCallError::NotSent {
            call: request.call.clone(),
            reason: "preparation never sends a request",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{args::ModelMode, transfer_policy};
    use hypertrial_contracts::{RecordId, RelPath, Text};
    use hypertrial_model::{
        ApiKey, ClaudeProvider, Gateway, MemorySink, OpenAiKey, OpenAiProvider, PriceTable,
        Provider,
    };
    use hypertrial_orchestration::ports::{Included, Part};
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc, sync::Arc};

    fn setup<'a>(path: &'a Path, provider: ModelProvider, model: &'a str) -> ModelSetup<'a> {
        ModelSetup {
            mode: ModelMode::Prepare,
            provider,
            model,
            max_cost: Cost::from_micro_dollars(1_000_000),
            state: path,
            target: "queue",
            credentials: None,
            ant_profile: None,
            sign_in_failed: Rc::new(RefCell::new(None)),
        }
    }
    fn request() -> ModelRequest {
        ModelRequest {
            call: RecordId::new("call-run-0001-1").unwrap(),
            stage: Text::new("claims-stated").unwrap(),
            prompt_version: Text::new("claims-stated/3").unwrap(),
            parts: vec![
                Part::Instruction("Inspect the queue".into()),
                Part::Included(Included::new(
                    RelPath::new("README.md").unwrap(),
                    None,
                    b"Bounded queue".to_vec(),
                )),
            ],
            schema: json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}),
            max_output_tokens: 256,
        }
    }
    fn prepare_path(root: &Path, provider: ModelProvider, model: &str, body: &[u8]) -> PathBuf {
        root.join("transfer-prepared")
            .join("queue")
            .join(provider.name())
            .join(Digest::of_bytes(model.as_bytes()).to_string())
            .join(format!("{}.json", Digest::of_bytes(body)))
    }
    #[test]
    fn prepares_production_wire_bytes_and_authorizes_only_the_inspected_body() {
        let dir = tempfile::tempdir().unwrap();
        for (provider, model) in [
            (ModelProvider::Anthropic, "claude-haiku-5-5"),
            (ModelProvider::OpenAi, "gpt-6.1-terra"),
        ] {
            let setup = setup(dir.path(), provider, model);
            let port = PrepareModels::new(&setup).unwrap();
            let request = request();
            assert!(matches!(
                port.worst_case(&request),
                Err(ModelCallError::NotSent { .. })
            ));
            let prepared =
                to_request(&request, &port.identity.model, "1970-01-01T00:00:00Z").unwrap();
            let body = match provider {
                ModelProvider::Anthropic => encode_claude(&prepared).unwrap(),
                ModelProvider::OpenAi => encode_openai(&prepared).unwrap(),
            };
            let path = prepare_path(dir.path(), provider, model, &body);
            assert_eq!(fs::read(&path).unwrap(), body);
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert!(port.prepare(&request).is_ok());
            let actual: Box<dyn Provider> = match provider {
                ModelProvider::Anthropic => Box::new(ClaudeProvider::new(
                    ApiKey::new("sk-ant-xxxxxxxxxxxxxxxxxxxx").unwrap(),
                )),
                ModelProvider::OpenAi => Box::new(OpenAiProvider::new(
                    OpenAiKey::new("sk-xxxxxxxxxxxxxxxxxxxx").unwrap(),
                )),
            };
            assert_eq!(actual.encode(&prepared).unwrap(), body);
            assert!(transfer_policy::load(&setup).is_err());
            let policy_dir = dir.path().join("transfer-policy");
            if !policy_dir.exists() {
                fs::create_dir(&policy_dir).unwrap();
                fs::set_permissions(&policy_dir, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let policy = json!({"format":"hypertrial-transfer/1","target":"queue","provider":provider.name(),"model":model,"body_sha256":[Digest::of_bytes(&body)]});
            fs::write(
                policy_dir.join(format!("queue.{}.json", provider.name())),
                policy.to_string(),
            )
            .unwrap();
            let allow = transfer_policy::load(&setup).unwrap();
            let gateway = Gateway::new(
                actual,
                Arc::new(PriceTable::builtin().unwrap()),
                setup.max_cost,
                allow,
                Arc::new(MemorySink::new()),
                &[],
            )
            .unwrap();
            assert!(gateway.worst_case(&prepared).is_ok());
            let mut altered = prepared;
            altered.system.push_str(" altered");
            assert!(gateway.worst_case(&altered).is_err());
            fs::write(path, b"tampered").unwrap();
            assert!(port.prepare(&request).is_err());
        }
    }
    #[test]
    fn preparation_rejects_a_linked_directory_without_touching_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("transfer-prepared")).unwrap();
        let setup = setup(dir.path(), ModelProvider::Anthropic, "claude-haiku-5-5");
        let port = PrepareModels::new(&setup).unwrap();
        assert!(port.prepare(&request()).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
