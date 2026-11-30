//! The scene pod spec and the cluster calls on it. The supervisor runs as a native sidecar (an
//! init container with `restartPolicy: Always`, so it is up before the engine) and creates the
//! engine's control FIFOs on a volume both mount; the engine container only redirects its
//! streams to them. The engine holds no credentials and no service account token; the
//! supervisor holds the projected mint and telemetry tokens and reads the pod's annotations
//! through the downward API. Both are non-root with a read-only root filesystem, no
//! capabilities and no privilege escalation, under the restricted pod security level.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::{
    Capabilities, Container, ContainerStatus, DownwardAPIProjection, DownwardAPIVolumeFile,
    EmptyDirVolumeSource, EnvVar, HTTPGetAction, ObjectFieldSelector, Pod, PodSecurityContext,
    PodSpec, Probe, ProjectedVolumeSource, ResourceRequirements, SeccompProfile, SecurityContext,
    ServiceAccountTokenProjection, Toleration, Volume, VolumeMount, VolumeProjection,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};

use crate::assignment::{
    ANNOTATION_ENGINE_IMAGE, ANNOTATION_FAILED_AT, ANNOTATION_ROOM_EMPTY_SINCE,
    ANNOTATION_SUPERVISOR_IMAGE, Assignment,
};
use crate::config::Cli;
use crate::content::{default_genesis_about, realm_of_about};

pub const ENGINE: &str = "engine";
pub const SUPERVISOR: &str = "supervisor";
pub const MINT_AUDIENCE: &str = "multiplayer-hosting-mint";
pub const TELEMETRY_AUDIENCE: &str = "scene-telemetry";
pub const TOKEN_EXPIRATION_SECS: i64 = 600;
/// The supervisor's defaults (`scene-supervisor` `config.rs`), set explicitly.
pub const CONTROL_DIR: &str = "/run/scene-control";
pub const STARTS_DIR: &str = "/run/scene-supervisor";
pub const PODINFO_DIR: &str = "/etc/scene-pod";
pub const TOKENS_DIR: &str = "/var/run/secrets/tokens";
/// The engine's `HOME`: its session log, scene locks and asset cache, under the read-only root.
pub const ENGINE_HOME: &str = "/data";
pub const SUPERVISOR_PORT: i32 = 9090;
/// The supervisor's exit codes: 75 `scene-broken` (restarted by the kubelet), 78 a fatal mint
/// refusal or `scene-failed` (the pod is replaced after the scene's cooldown).
pub const EXIT_BROKEN: i32 = 75;
pub const EXIT_FATAL: i32 = 78;
/// The UID and GID both containers run as; the FIFOs are 0660, so they share the group.
pub const RUN_AS: i64 = 65532;
/// The engine's entrypoint: its arguments follow as `$@`, so none is shell-parsed.
const ENGINE_SCRIPT: &str =
    r#"exec headless "$@" <"$SCENE_CONTROL_DIR/ctl.in" >"$SCENE_CONTROL_DIR/ctl.out""#;

/// What the pod spec takes from configuration.
#[derive(Debug, Clone)]
pub struct PodTemplate {
    pub namespace: String,
    pub service_account: String,
    pub engine_image: String,
    pub supervisor_image: String,
    pub engine_args: Vec<String>,
    pub memory_request: String,
    pub cpu_request: String,
    pub memory_limit: String,
    pub cpu_limit: Option<String>,
    pub node_selector: BTreeMap<String, String>,
    pub tolerations: Vec<crate::config::Toleration>,
    pub mint_url: String,
    pub engine_home_size: String,
    pub telemetry_url: Option<String>,
    pub env: Option<String>,
    /// The engine's per-scene, per-tick log budget (`DCL_SCENE_LOG_MAX_LINES`,
    /// `DCL_SCENE_LOG_MAX_LINE_BYTES`); unset when the configured value is invalid.
    pub log_max_lines: Option<u32>,
    pub log_max_line_bytes: Option<u32>,
}

/// The legacy service's engine log budget: 1000 lines per tick, 8192 bytes per line.
pub const DEFAULT_LOG_MAX_LINES: &str = "1000";
pub const DEFAULT_LOG_MAX_LINE_BYTES: &str = "8192";

/// A positive 31-bit count, else `None` (and a warning): an invalid budget is left to the
/// engine's own default rather than refusing to start.
pub fn log_budget(name: &str, raw: &str) -> Option<u32> {
    match raw.trim().parse::<u32>() {
        Ok(n) if (1..=0x7fff_ffff).contains(&n) => Some(n),
        _ => {
            tracing::warn!(
                setting = name,
                value = raw,
                "invalid engine log budget; not set"
            );
            None
        }
    }
}

impl PodTemplate {
    /// Refuses a configuration that gives scene engines no realm to boot into.
    pub fn from_cli(cli: &Cli) -> anyhow::Result<Self> {
        let mut engine_args = vec![
            "--orchestrated".to_owned(),
            // No Pulse listener session without the controller's grant.
            "--require-pulse-grant".to_owned(),
            "--scene-threads".to_owned(),
            cli.scene_threads.to_string(),
        ];
        // Genesis City's realm, the node the controller reads `/about` from: content and signed
        // fetches name it, never the engine's `localhost:8000` default. It lists no scenes, and
        // an orchestrated engine loads none by distance.
        let about = cli
            .genesis_about_url
            .clone()
            .unwrap_or_else(|| default_genesis_about(&cli.content_url));
        let realm = realm_of_about(&about).ok_or_else(|| {
            anyhow::anyhow!(
                "the Genesis about URL {about:?} does not end in /about: scene engines would get no realm"
            )
        })?;
        engine_args.push("--realm".to_owned());
        engine_args.push(realm.to_owned());
        for (service, url) in &cli.engine_service_urls.0 {
            engine_args.push(format!("--{service}"));
            engine_args.push(url.clone());
        }
        Ok(Self {
            namespace: cli.namespace.clone(),
            service_account: cli.scene_service_account.clone(),
            engine_image: cli.engine_image.clone(),
            supervisor_image: cli.supervisor_image.clone(),
            engine_args,
            memory_request: cli.memory_request.clone(),
            cpu_request: cli.cpu_request.clone(),
            memory_limit: cli.memory_limit.clone(),
            cpu_limit: cli.cpu_limit.clone(),
            node_selector: cli.node_selector.0.clone(),
            tolerations: cli.tolerations.0.clone(),
            mint_url: cli.mint_url.clone(),
            engine_home_size: cli.engine_home_size.clone(),
            telemetry_url: cli.telemetry_url.clone(),
            env: cli.env.clone(),
            log_max_lines: log_budget(
                "MULTIPLAYER_HOSTING_ENGINE_LOG_MAX_LINES",
                &cli.engine_log_max_lines,
            ),
            log_max_line_bytes: log_budget(
                "MULTIPLAYER_HOSTING_ENGINE_LOG_MAX_LINE_BYTES",
                &cli.engine_log_max_line_bytes,
            ),
        })
    }

    /// The engine container's command: `sh -c` redirecting to the FIFOs, then its arguments.
    pub fn engine_command(&self) -> Vec<String> {
        let mut command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            ENGINE_SCRIPT.to_owned(),
            "headless".to_owned(),
        ];
        command.extend(self.engine_args.iter().cloned());
        command
    }

    pub fn pod(&self, assignment: &Assignment) -> Pod {
        let hardened = SecurityContext {
            allow_privilege_escalation: Some(false),
            read_only_root_filesystem: Some(true),
            run_as_non_root: Some(true),
            privileged: Some(false),
            capabilities: Some(Capabilities {
                drop: Some(vec!["ALL".into()]),
                add: None,
            }),
            seccomp_profile: Some(runtime_default()),
            ..Default::default()
        };
        let mount = |name: &str, path: &str, read_only: bool| VolumeMount {
            name: name.into(),
            mount_path: path.into(),
            read_only: Some(read_only),
            ..Default::default()
        };
        let env = |name: &str, value: &str| EnvVar {
            name: name.into(),
            value: Some(value.into()),
            value_from: None,
        };
        let probe = |path: &str| Probe {
            http_get: Some(HTTPGetAction {
                path: Some(path.into()),
                port: IntOrString::Int(SUPERVISOR_PORT),
                ..Default::default()
            }),
            period_seconds: Some(5),
            ..Default::default()
        };
        let mut limits =
            BTreeMap::from([("memory".to_owned(), Quantity(self.memory_limit.clone()))]);
        if let Some(cpu) = &self.cpu_limit {
            limits.insert("cpu".into(), Quantity(cpu.clone()));
        }
        let mut engine_env = vec![
            env("HOME", ENGINE_HOME),
            env("SCENE_CONTROL_DIR", CONTROL_DIR),
        ];
        if let Some(n) = self.log_max_lines {
            engine_env.push(env("DCL_SCENE_LOG_MAX_LINES", &n.to_string()));
        }
        if let Some(n) = self.log_max_line_bytes {
            engine_env.push(env("DCL_SCENE_LOG_MAX_LINE_BYTES", &n.to_string()));
        }
        let engine = Container {
            name: ENGINE.into(),
            image: Some(self.engine_image.clone()),
            command: Some(self.engine_command()),
            env: Some(engine_env),
            resources: Some(ResourceRequirements {
                requests: Some(BTreeMap::from([
                    ("memory".into(), Quantity(self.memory_request.clone())),
                    ("cpu".into(), Quantity(self.cpu_request.clone())),
                ])),
                limits: Some(limits),
                ..Default::default()
            }),
            security_context: Some(hardened.clone()),
            volume_mounts: Some(vec![
                mount("control", CONTROL_DIR, false),
                mount("engine-tmp", "/tmp", false),
                mount("engine-home", ENGINE_HOME, false),
            ]),
            ..Default::default()
        };
        let mut supervisor_env = vec![
            env("MINT_URL", &self.mint_url),
            env("MINT_TOKEN_PATH", &format!("{TOKENS_DIR}/{MINT_AUDIENCE}")),
            env(
                "TELEMETRY_TOKEN_PATH",
                &format!("{TOKENS_DIR}/{TELEMETRY_AUDIENCE}"),
            ),
            env(
                "SCENE_ANNOTATIONS_PATH",
                &format!("{PODINFO_DIR}/annotations"),
            ),
            env("SCENE_CONTROL_DIR", CONTROL_DIR),
            env(
                "SCENE_ENGINE_STARTS_PATH",
                &format!("{STARTS_DIR}/engine-starts"),
            ),
            env(
                "SCENE_SUPERVISOR_BIND",
                &format!("0.0.0.0:{SUPERVISOR_PORT}"),
            ),
        ];
        if let Some(url) = &self.telemetry_url {
            supervisor_env.push(env("OTEL_EXPORTER_OTLP_ENDPOINT", url));
        }
        if let Some(value) = &self.env {
            supervisor_env.push(env("ENV", value));
        }
        let supervisor = Container {
            name: SUPERVISOR.into(),
            image: Some(self.supervisor_image.clone()),
            // A native sidecar: started before the engine, restarted whatever its exit.
            restart_policy: Some("Always".into()),
            env: Some(supervisor_env),
            ports: Some(vec![k8s_openapi::api::core::v1::ContainerPort {
                name: Some("supervisor".into()),
                container_port: SUPERVISOR_PORT,
                ..Default::default()
            }]),
            // The engine container starts only once the FIFOs exist.
            startup_probe: Some(Probe {
                failure_threshold: Some(60),
                period_seconds: Some(1),
                ..probe("/health/started")
            }),
            readiness_probe: Some(probe("/health/ready")),
            liveness_probe: Some(probe("/health/live")),
            resources: Some(ResourceRequirements {
                requests: Some(BTreeMap::from([
                    ("memory".into(), Quantity("32Mi".into())),
                    ("cpu".into(), Quantity("20m".into())),
                ])),
                limits: Some(BTreeMap::from([("memory".into(), Quantity("64Mi".into()))])),
                ..Default::default()
            }),
            security_context: Some(hardened),
            volume_mounts: Some(vec![
                mount("control", CONTROL_DIR, false),
                mount("supervisor-state", STARTS_DIR, false),
                mount("tokens", TOKENS_DIR, true),
                mount("podinfo", PODINFO_DIR, true),
            ]),
            ..Default::default()
        };
        let token = |audience: &str| VolumeProjection {
            service_account_token: Some(ServiceAccountTokenProjection {
                audience: Some(audience.into()),
                expiration_seconds: Some(TOKEN_EXPIRATION_SECS),
                path: audience.into(),
            }),
            ..Default::default()
        };
        let field = |path: &str, field_path: &str| DownwardAPIVolumeFile {
            path: path.into(),
            field_ref: Some(ObjectFieldSelector {
                field_path: field_path.into(),
                api_version: None,
            }),
            ..Default::default()
        };
        let empty = |name: &str, size: &str| Volume {
            name: name.into(),
            empty_dir: Some(EmptyDirVolumeSource {
                medium: None,
                size_limit: Some(Quantity(size.into())),
            }),
            ..Default::default()
        };
        let volumes = vec![
            empty("control", "1Mi"),
            empty("supervisor-state", "1Mi"),
            empty("engine-tmp", "256Mi"),
            empty("engine-home", &self.engine_home_size),
            Volume {
                name: "tokens".into(),
                projected: Some(ProjectedVolumeSource {
                    sources: Some(vec![token(MINT_AUDIENCE), token(TELEMETRY_AUDIENCE)]),
                    default_mode: Some(0o440),
                }),
                ..Default::default()
            },
            Volume {
                name: "podinfo".into(),
                projected: Some(ProjectedVolumeSource {
                    sources: Some(vec![VolumeProjection {
                        downward_api: Some(DownwardAPIProjection {
                            items: Some(vec![
                                field("annotations", "metadata.annotations"),
                                field("labels", "metadata.labels"),
                            ]),
                        }),
                        ..Default::default()
                    }]),
                    default_mode: Some(0o440),
                }),
                ..Default::default()
            },
        ];
        let mut annotations = assignment.annotations();
        annotations.insert(ANNOTATION_ENGINE_IMAGE.into(), self.engine_image.clone());
        annotations.insert(
            ANNOTATION_SUPERVISOR_IMAGE.into(),
            self.supervisor_image.clone(),
        );
        Pod {
            metadata: ObjectMeta {
                name: Some(assignment.pod_name()),
                namespace: Some(self.namespace.clone()),
                labels: Some(assignment.labels()),
                annotations: Some(annotations),
                ..Default::default()
            },
            spec: Some(PodSpec {
                init_containers: Some(vec![supervisor]),
                containers: vec![engine],
                volumes: Some(volumes),
                service_account_name: Some(self.service_account.clone()),
                automount_service_account_token: Some(false),
                enable_service_links: Some(false),
                host_network: Some(false),
                host_pid: Some(false),
                host_ipc: Some(false),
                // The engine restarts even after exit 0: a supervisor restart closes its stdin.
                restart_policy: Some("Always".into()),
                termination_grace_period_seconds: Some(15),
                node_selector: (!self.node_selector.is_empty()).then(|| self.node_selector.clone()),
                tolerations: (!self.tolerations.is_empty()).then(|| {
                    self.tolerations
                        .iter()
                        .map(|t| Toleration {
                            key: Some(t.key.clone()),
                            operator: Some(
                                if t.value.is_some() { "Equal" } else { "Exists" }.into(),
                            ),
                            value: t.value.clone(),
                            effect: Some(t.effect.clone()),
                            toleration_seconds: None,
                        })
                        .collect()
                }),
                security_context: Some(PodSecurityContext {
                    run_as_non_root: Some(true),
                    run_as_user: Some(RUN_AS),
                    run_as_group: Some(RUN_AS),
                    fs_group: Some(RUN_AS),
                    seccomp_profile: Some(runtime_default()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            status: None,
        }
    }
}

fn runtime_default() -> SeccompProfile {
    SeccompProfile {
        type_: "RuntimeDefault".into(),
        localhost_profile: None,
    }
}

/// What reconciliation does with a pod, from its status alone. Container restarts never fail a
/// pod: the kubelet backs them off (up to 5 minutes) for as long as the pod lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Running,
    Terminating,
    /// The supervisor last exited 0: the scene was superseded.
    Completed,
    /// The pod failed (or was evicted), or the supervisor refused fatally (78): the scene cools
    /// down.
    Failed,
}

pub fn health(pod: &Pod) -> Health {
    if pod.metadata.deletion_timestamp.is_some() {
        return Health::Terminating;
    }
    let status = pod.status.as_ref();
    match status.and_then(|s| s.phase.as_deref()) {
        Some("Succeeded") => return Health::Completed,
        Some("Failed") => return Health::Failed,
        _ => {}
    }
    match container_status(pod, SUPERVISOR).and_then(last_exit) {
        Some(EXIT_FATAL) => Health::Failed,
        Some(0) => Health::Completed,
        _ => Health::Running,
    }
}

/// Waiting reasons a container does not leave on its own.
const STUCK_REASONS: &[&str] = &[
    "ImagePullBackOff",
    "ErrImagePull",
    "InvalidImageName",
    "CreateContainerError",
    "CreateContainerConfigError",
];

/// Created at least `after` ago and still `Pending` (unschedulable, or its supervisor never
/// started), or a container waits on its image or its creation. `CrashLoopBackOff` is not
/// stuck: the kubelet retries it.
pub fn stuck(pod: &Pod, now: chrono::DateTime<chrono::Utc>, after: chrono::Duration) -> bool {
    let Some(created) = pod
        .metadata
        .creation_timestamp
        .as_ref()
        .and_then(|t| chrono::DateTime::from_timestamp(t.0.as_second(), 0))
    else {
        return false;
    };
    if created + after > now {
        return false;
    }
    let pending = pod.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Pending");
    pending
        || statuses(pod).any(|c| {
            c.state
                .as_ref()
                .and_then(|s| s.waiting.as_ref())
                .and_then(|w| w.reason.as_deref())
                .is_some_and(|r| STUCK_REASONS.contains(&r))
        })
}

/// Either container waits in `CrashLoopBackOff`.
pub fn crash_looping(pod: &Pod) -> bool {
    statuses(pod).any(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.waiting.as_ref())
            .and_then(|w| w.reason.as_deref())
            == Some("CrashLoopBackOff")
    })
}

/// The exit code of the container's current termination, else its last one.
fn last_exit(c: &ContainerStatus) -> Option<i32> {
    let terminated = |s: &Option<k8s_openapi::api::core::v1::ContainerState>| {
        s.as_ref()?.terminated.as_ref().map(|t| t.exit_code)
    };
    terminated(&c.state).or_else(|| terminated(&c.last_state))
}

fn statuses(pod: &Pod) -> impl Iterator<Item = &ContainerStatus> {
    let status = pod.status.as_ref();
    let regular = status.and_then(|s| s.container_statuses.as_deref());
    let init = status.and_then(|s| s.init_container_statuses.as_deref());
    regular
        .unwrap_or_default()
        .iter()
        .chain(init.unwrap_or_default())
}

/// A container's status, the supervisor's among the init containers.
pub fn container_status<'a>(pod: &'a Pod, name: &str) -> Option<&'a ContainerStatus> {
    statuses(pod).find(|c| c.name == name)
}

pub fn container_image<'a>(pod: &'a Pod, name: &str) -> Option<&'a str> {
    let spec = pod.spec.as_ref()?;
    spec.containers
        .iter()
        .chain(spec.init_containers.as_deref().unwrap_or_default())
        .find(|c| c.name == name)?
        .image
        .as_deref()
}

/// The engine and supervisor images recorded on the pod at creation.
pub fn recorded_images(pod: &Pod) -> Option<(&str, &str)> {
    let annotations = pod.metadata.annotations.as_ref()?;
    Some((
        annotations.get(ANNOTATION_ENGINE_IMAGE)?.as_str(),
        annotations.get(ANNOTATION_SUPERVISOR_IMAGE)?.as_str(),
    ))
}

pub fn failed_at(pod: &Pod) -> Option<chrono::DateTime<chrono::Utc>> {
    pod.metadata
        .annotations
        .as_ref()?
        .get(ANNOTATION_FAILED_AT)
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|t| t.with_timezone(&chrono::Utc))
}

pub fn empty_since(pod: &Pod) -> Option<chrono::DateTime<chrono::Utc>> {
    pod.metadata
        .annotations
        .as_ref()?
        .get(ANNOTATION_ROOM_EMPTY_SINCE)
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|t| t.with_timezone(&chrono::Utc))
}

pub fn assignment_of(pod: &Pod) -> Option<Assignment> {
    let empty = BTreeMap::new();
    Assignment::from_pod_metadata(
        pod.metadata.name.as_deref()?,
        pod.metadata.labels.as_ref().unwrap_or(&empty),
        pod.metadata.annotations.as_ref().unwrap_or(&empty),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Created {
    Created,
    /// The pod already exists and is not terminating: the other replica, or an earlier event,
    /// created it.
    Exists,
    /// The pod of the same name is being deleted; the next event or pass creates it again.
    Terminating,
}

/// The scene namespace's pods.
#[derive(Clone)]
pub struct Pods {
    api: Api<Pod>,
}

impl Pods {
    pub fn new(client: kube::Client, namespace: &str) -> Self {
        Self {
            api: Api::namespaced(client, namespace),
        }
    }

    pub async fn list(&self) -> kube::Result<Vec<Pod>> {
        Ok(self
            .api
            .list(&ListParams::default().labels(&crate::assignment::selector()))
            .await?
            .items)
    }

    pub async fn get(&self, name: &str) -> kube::Result<Option<Pod>> {
        self.api.get_opt(name).await
    }

    /// A create conflict is success when the existing pod is live.
    pub async fn create(&self, pod: &Pod) -> kube::Result<Created> {
        match self.api.create(&PostParams::default(), pod).await {
            Ok(_) => Ok(Created::Created),
            Err(kube::Error::Api(status)) if status.code == 409 => {
                let name = pod.metadata.name.as_deref().unwrap_or_default();
                Ok(match self.api.get_opt(name).await? {
                    Some(existing) if existing.metadata.deletion_timestamp.is_none() => {
                        Created::Exists
                    }
                    _ => Created::Terminating,
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Idempotent: a pod already gone is success. `uid` (and `resource_version`, when the
    /// decision was made on a snapshot of the pod) must still match, so a recreated or changed
    /// pod is never deleted on a stale reading.
    pub async fn delete(
        &self,
        name: &str,
        uid: Option<&str>,
        resource_version: Option<&str>,
    ) -> kube::Result<()> {
        let params = DeleteParams {
            preconditions: Some(kube::api::Preconditions {
                uid: uid.map(str::to_owned),
                resource_version: resource_version.map(str::to_owned),
            }),
            ..DeleteParams::default()
        };
        self.api.delete_opt(name, &params).await.map(|_| ())
    }

    /// Stamps `failed-at` once, on that version of the pod.
    pub async fn set_failed_at(
        &self,
        name: &str,
        resource_version: Option<&str>,
        at: chrono::DateTime<chrono::Utc>,
    ) -> kube::Result<()> {
        let value = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut patch = serde_json::json!({
            "metadata": { "annotations": { ANNOTATION_FAILED_AT: value } }
        });
        if let Some(rv) = resource_version {
            patch["metadata"]["resourceVersion"] = serde_json::json!(rv);
        }
        self.api
            .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
            .map(|_| ())
    }

    /// Sets or clears `room-empty-since` (a merge patch: the other annotations are untouched).
    /// With `resource_version`, the patch applies only to that version of the pod.
    pub async fn set_empty_since(
        &self,
        name: &str,
        resource_version: Option<&str>,
        since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> kube::Result<()> {
        let value = since.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let mut patch = serde_json::json!({
            "metadata": { "annotations": { ANNOTATION_ROOM_EMPTY_SINCE: value } }
        });
        if let Some(rv) = resource_version {
            patch["metadata"]["resourceVersion"] = serde_json::json!(rv);
        }
        self.api
            .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k8s_openapi::api::core::v1::{ContainerState, ContainerStateTerminated, PodStatus};

    fn template() -> PodTemplate {
        PodTemplate::from_cli(
            &crate::config::tests::parse(&[
                "--engine-service-urls",
                "catalyst=https://node.example.org",
                "--node-selector",
                "pool=scenes",
                "--tolerations",
                "dedicated=scenes:NoSchedule",
            ])
            .unwrap(),
        )
        .unwrap()
    }

    fn assignment() -> Assignment {
        Assignment {
            room: "scene:main:bafkreiscene".into(),
            realm: "main".into(),
            entity_hash: "bafkreiscene".into(),
            base_parcel: crate::assignment::Parcel { x: 1, y: 2 },
            parcels: vec![crate::assignment::Parcel { x: 1, y: 2 }],
            content_url: "https://node.example.org/content".into(),
            execution_id: "e".into(),
        }
    }

    #[test]
    fn the_engine_holds_no_credentials_and_reads_its_fifos() {
        let pod = template().pod(&assignment());
        let spec = pod.spec.as_ref().unwrap();
        assert_eq!(spec.automount_service_account_token, Some(false));
        assert_eq!(spec.containers.len(), 1);
        let engine = &spec.containers[0];
        assert_eq!(engine.name, ENGINE);
        let mounts: Vec<_> = engine
            .volume_mounts
            .as_ref()
            .unwrap()
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        assert_eq!(mounts, ["control", "engine-tmp", "engine-home"]);
        let home = spec
            .volumes
            .as_ref()
            .unwrap()
            .iter()
            .find(|v| v.name == "engine-home")
            .unwrap();
        assert_eq!(
            home.empty_dir.as_ref().unwrap().size_limit,
            Some(Quantity("1Gi".into()))
        );
        assert_eq!(
            engine.command.as_ref().unwrap(),
            &[
                "sh",
                "-c",
                r#"exec headless "$@" <"$SCENE_CONTROL_DIR/ctl.in" >"$SCENE_CONTROL_DIR/ctl.out""#,
                "headless",
                "--orchestrated",
                "--require-pulse-grant",
                "--scene-threads",
                "2",
                "--realm",
                "http://127.0.0.1:5000",
                "--catalyst",
                "https://node.example.org"
            ]
        );
        let env: Vec<_> = engine
            .env
            .as_ref()
            .unwrap()
            .iter()
            .map(|e| (e.name.as_str(), e.value.as_deref().unwrap()))
            .collect();
        assert_eq!(
            env,
            [
                ("HOME", "/data"),
                ("SCENE_CONTROL_DIR", "/run/scene-control"),
                ("DCL_SCENE_LOG_MAX_LINES", "1000"),
                ("DCL_SCENE_LOG_MAX_LINE_BYTES", "8192"),
            ]
        );
    }

    fn realm_arg(args: &[&str]) -> Option<String> {
        let template = PodTemplate::from_cli(&crate::config::tests::parse(args).unwrap()).unwrap();
        let at = template.engine_args.iter().position(|a| a == "--realm")?;
        template.engine_args.get(at + 1).cloned()
    }

    #[test]
    fn the_engine_realm_is_the_node_the_genesis_about_names() {
        assert_eq!(realm_arg(&[]).as_deref(), Some("http://127.0.0.1:5000"));
        assert_eq!(
            realm_arg(&["--genesis-about-url", "https://node.example.org/about/"]).as_deref(),
            Some("https://node.example.org")
        );
        // the engine appends `/about` itself: a URL it cannot be cut from refuses to start
        let cli = crate::config::tests::parse(&[
            "--genesis-about-url",
            "https://node.example.org/status",
        ])
        .unwrap();
        assert!(PodTemplate::from_cli(&cli).is_err());
    }

    #[test]
    fn the_pod_records_the_images_it_was_created_with() {
        let pod = template().pod(&assignment());
        assert_eq!(
            recorded_images(&pod),
            Some((
                crate::config::tests::ENGINE,
                crate::config::tests::SUPERVISOR
            ))
        );
        assert_eq!(
            (
                container_image(&pod, ENGINE),
                container_image(&pod, SUPERVISOR)
            ),
            (
                Some(crate::config::tests::ENGINE),
                Some(crate::config::tests::SUPERVISOR)
            )
        );
    }

    #[test]
    fn the_supervisor_is_a_native_sidecar_with_the_tokens() {
        let pod = template().pod(&assignment());
        let spec = pod.spec.as_ref().unwrap();
        let supervisor = &spec.init_containers.as_ref().unwrap()[0];
        assert_eq!(supervisor.name, SUPERVISOR);
        assert_eq!(supervisor.restart_policy.as_deref(), Some("Always"));
        let env: BTreeMap<_, _> = supervisor
            .env
            .as_ref()
            .unwrap()
            .iter()
            .map(|e| (e.name.as_str(), e.value.clone().unwrap()))
            .collect();
        assert_eq!(
            env["MINT_TOKEN_PATH"],
            "/var/run/secrets/tokens/multiplayer-hosting-mint"
        );
        assert_eq!(
            env["TELEMETRY_TOKEN_PATH"],
            "/var/run/secrets/tokens/scene-telemetry"
        );
        assert_eq!(env["SCENE_ANNOTATIONS_PATH"], "/etc/scene-pod/annotations");
        assert_eq!(env["SCENE_CONTROL_DIR"], "/run/scene-control");
        assert_eq!(
            env["SCENE_ENGINE_STARTS_PATH"],
            "/run/scene-supervisor/engine-starts"
        );
        assert_eq!(env["SCENE_SUPERVISOR_BIND"], "0.0.0.0:9090");
        assert!(env["MINT_URL"].ends_with("/internal/multiplayer-hosting/v1/credentials"));
        assert!(!env.contains_key("OTEL_EXPORTER_OTLP_ENDPOINT"));
        let started = supervisor
            .startup_probe
            .as_ref()
            .unwrap()
            .http_get
            .as_ref()
            .unwrap();
        assert_eq!(started.path.as_deref(), Some("/health/started"));
        assert_eq!(started.port, IntOrString::Int(9090));
        let ready = supervisor
            .readiness_probe
            .as_ref()
            .unwrap()
            .http_get
            .as_ref()
            .unwrap();
        assert_eq!(ready.path.as_deref(), Some("/health/ready"));
        assert_eq!(ready.port, IntOrString::Int(9090));
        assert!(
            supervisor
                .volume_mounts
                .as_ref()
                .unwrap()
                .iter()
                .any(|m| m.name == "tokens" && m.read_only == Some(true))
        );
        let tokens = spec
            .volumes
            .as_ref()
            .unwrap()
            .iter()
            .find(|v| v.name == "tokens")
            .unwrap();
        let sources = tokens.projected.as_ref().unwrap().sources.as_ref().unwrap();
        let mint = sources[0].service_account_token.as_ref().unwrap();
        assert_eq!(mint.audience.as_deref(), Some(MINT_AUDIENCE));
        assert_eq!(mint.path, MINT_AUDIENCE);
        assert_eq!(mint.expiration_seconds, Some(600));
        let telemetry = sources[1].service_account_token.as_ref().unwrap();
        assert_eq!(telemetry.audience.as_deref(), Some(TELEMETRY_AUDIENCE));
    }

    #[test]
    fn an_invalid_log_budget_is_left_unset() {
        assert_eq!(log_budget("x", "1000"), Some(1000));
        for bad in ["0", "-1", "lots", "", "2147483648"] {
            assert_eq!(log_budget("x", bad), None, "{bad}");
        }
        let mut template = template();
        template.log_max_lines = None;
        let pod = template.pod(&assignment());
        let engine = &pod.spec.unwrap().containers[0];
        assert!(
            !engine
                .env
                .as_ref()
                .unwrap()
                .iter()
                .any(|e| e.name == "DCL_SCENE_LOG_MAX_LINES")
        );
    }

    #[test]
    fn containers_are_hardened_and_sized() {
        let pod = template().pod(&assignment());
        let spec = pod.spec.unwrap();
        for c in spec
            .containers
            .iter()
            .chain(spec.init_containers.as_ref().unwrap())
        {
            let sc = c.security_context.as_ref().unwrap();
            assert_eq!(sc.allow_privilege_escalation, Some(false));
            assert_eq!(sc.read_only_root_filesystem, Some(true));
            assert_eq!(sc.run_as_non_root, Some(true));
            assert_eq!(
                sc.capabilities.as_ref().unwrap().drop.as_deref(),
                Some(&["ALL".to_owned()][..])
            );
            assert_eq!(sc.seccomp_profile.as_ref().unwrap().type_, "RuntimeDefault");
        }
        let resources = spec.containers[0].resources.as_ref().unwrap();
        assert_eq!(resources.requests.as_ref().unwrap()["memory"].0, "384Mi");
        assert_eq!(resources.requests.as_ref().unwrap()["cpu"].0, "250m");
        assert_eq!(resources.limits.as_ref().unwrap()["memory"].0, "512Mi");
        assert_eq!(spec.node_selector.unwrap()["pool"], "scenes");
        let toleration = &spec.tolerations.unwrap()[0];
        assert_eq!(toleration.operator.as_deref(), Some("Equal"));
        assert_eq!(toleration.effect.as_deref(), Some("NoSchedule"));
        assert_eq!(spec.restart_policy.as_deref(), Some("Always"));
        assert_eq!(spec.security_context.unwrap().fs_group, Some(RUN_AS));
    }

    fn with_status(engine: ContainerStatus, supervisor: ContainerStatus, phase: &str) -> Pod {
        Pod {
            status: Some(PodStatus {
                phase: Some(phase.into()),
                container_statuses: Some(vec![engine]),
                init_container_statuses: Some(vec![supervisor]),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn container(name: &str, restarts: i32, last_exit: Option<i32>) -> ContainerStatus {
        ContainerStatus {
            name: name.into(),
            restart_count: restarts,
            last_state: last_exit.map(|code| ContainerState {
                terminated: Some(ContainerStateTerminated {
                    exit_code: code,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn restarts_never_fail_a_pod() {
        let pod = with_status(
            container(ENGINE, 500, Some(1)),
            container(SUPERVISOR, 300, Some(75)),
            "Running",
        );
        assert_eq!(health(&pod), Health::Running);
    }

    #[test]
    fn health_reads_the_supervisor_s_exit_codes() {
        let pod = |supervisor| with_status(container(ENGINE, 1, None), supervisor, "Running");
        assert_eq!(
            health(&pod(container(SUPERVISOR, 1, Some(78)))),
            Health::Failed,
            "a fatal refusal is not retried"
        );
        assert_eq!(
            health(&pod(container(SUPERVISOR, 1, Some(0)))),
            Health::Completed,
            "superseded"
        );
        for code in [1, 75, 143] {
            assert_eq!(
                health(&pod(container(SUPERVISOR, 1, Some(code)))),
                Health::Running,
                "exit {code} is the kubelet's restart"
            );
        }
        assert_eq!(
            health(&with_status(
                container(ENGINE, 0, None),
                container(SUPERVISOR, 0, None),
                "Failed"
            )),
            Health::Failed
        );
    }

    #[test]
    fn the_current_termination_wins_over_the_last_one() {
        let mut supervisor = container(SUPERVISOR, 1, Some(0));
        supervisor.state = Some(ContainerState {
            terminated: Some(ContainerStateTerminated {
                exit_code: 78,
                ..Default::default()
            }),
            ..Default::default()
        });
        let pod = with_status(container(ENGINE, 1, None), supervisor, "Running");
        assert_eq!(health(&pod), Health::Failed);
    }

    #[test]
    fn a_pod_waiting_on_its_image_or_its_node_is_stuck_after_a_while() {
        use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
        let now = chrono::Utc::now();
        let after = chrono::Duration::seconds(300);
        let waiting = |reason: &str| {
            let mut engine = container(ENGINE, 0, None);
            engine.state = Some(ContainerState {
                waiting: Some(k8s_openapi::api::core::v1::ContainerStateWaiting {
                    reason: Some(reason.into()),
                    message: None,
                }),
                ..Default::default()
            });
            engine
        };
        let aged = |mut pod: Pod, secs: i64| {
            let at = (now - chrono::Duration::seconds(secs)).timestamp();
            pod.metadata.creation_timestamp =
                Some(Time(k8s_openapi::jiff::Timestamp::from_second(at).unwrap()));
            pod
        };
        let pull = || {
            with_status(
                waiting("ImagePullBackOff"),
                container(SUPERVISOR, 0, None),
                "Running",
            )
        };
        assert!(stuck(&aged(pull(), 301), now, after));
        assert!(!stuck(&aged(pull(), 10), now, after), "not yet");
        let unschedulable = with_status(
            container(ENGINE, 0, None),
            container(SUPERVISOR, 0, None),
            "Pending",
        );
        assert!(stuck(&aged(unschedulable, 301), now, after));
        let looping = with_status(
            waiting("CrashLoopBackOff"),
            container(SUPERVISOR, 0, None),
            "Running",
        );
        assert!(
            !stuck(&aged(looping, 3000), now, after),
            "left to the kubelet"
        );
    }

    #[test]
    fn a_crash_looping_container_is_left_to_the_kubelet() {
        let mut engine = container(ENGINE, 1, Some(1));
        engine.state = Some(ContainerState {
            waiting: Some(k8s_openapi::api::core::v1::ContainerStateWaiting {
                reason: Some("CrashLoopBackOff".into()),
                message: None,
            }),
            ..Default::default()
        });
        let pod = with_status(engine, container(SUPERVISOR, 0, None), "Running");
        assert_eq!(health(&pod), Health::Running);
        assert!(crash_looping(&pod));
    }
}
