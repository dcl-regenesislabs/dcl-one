//! The scene pod spec and the cluster calls on it. Two containers share one volume for the
//! engine's control FIFOs: the engine (no credentials, no service account token) and the
//! supervisor (the projected mint and telemetry tokens and the pod's annotations through the
//! downward API). Both are non-root with a read-only root filesystem, no capabilities and no
//! privilege escalation, under the restricted pod security level.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::{
    Capabilities, Container, ContainerStatus, DownwardAPIProjection, DownwardAPIVolumeFile,
    EmptyDirVolumeSource, EnvVar, ObjectFieldSelector, Pod, PodSecurityContext, PodSpec,
    ProjectedVolumeSource, ResourceRequirements, SeccompProfile, SecurityContext,
    ServiceAccountTokenProjection, Toleration, Volume, VolumeMount, VolumeProjection,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};

use crate::assignment::{ANNOTATION_ROOM_EMPTY_SINCE, Assignment};
use crate::config::Cli;

pub const ENGINE: &str = "engine";
pub const SUPERVISOR: &str = "supervisor";
pub const MINT_AUDIENCE: &str = "multiplayer-hosting-mint";
pub const TELEMETRY_AUDIENCE: &str = "scene-telemetry";
pub const TOKEN_EXPIRATION_SECS: i64 = 600;
pub const CONTROL_DIR: &str = "/run/scene-control";
pub const PODINFO_DIR: &str = "/etc/scene";
pub const TOKENS_DIR: &str = "/var/run/secrets/multiplayer-hosting";
pub const MINT_TOKEN_FILE: &str = "mint-token";
pub const TELEMETRY_TOKEN_FILE: &str = "telemetry-token";
/// The UID and GID both containers run as.
pub const RUN_AS: i64 = 65532;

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
    pub telemetry_url: Option<String>,
}

impl PodTemplate {
    pub fn from_cli(cli: &Cli) -> Self {
        let mut engine_args = vec![
            "--orchestrated".to_owned(),
            "--scene-threads".to_owned(),
            cli.scene_threads.to_string(),
        ];
        for (service, url) in &cli.engine_service_urls.0 {
            engine_args.push(format!("--{service}"));
            engine_args.push(url.clone());
        }
        Self {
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
            telemetry_url: cli.telemetry_url.clone(),
        }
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
        let mut limits =
            BTreeMap::from([("memory".to_owned(), Quantity(self.memory_limit.clone()))]);
        if let Some(cpu) = &self.cpu_limit {
            limits.insert("cpu".into(), Quantity(cpu.clone()));
        }
        let engine = Container {
            name: ENGINE.into(),
            image: Some(self.engine_image.clone()),
            args: Some(self.engine_args.clone()),
            env: Some(vec![env("CONTROL_DIR", CONTROL_DIR)]),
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
            ]),
            ..Default::default()
        };
        let mut supervisor_env = vec![
            env("CONTROL_DIR", CONTROL_DIR),
            env("SCENE_SUPERVISOR_MINT_URL", &self.mint_url),
            env(
                "SCENE_SUPERVISOR_MINT_TOKEN_FILE",
                &format!("{TOKENS_DIR}/{MINT_TOKEN_FILE}"),
            ),
            env(
                "SCENE_SUPERVISOR_TELEMETRY_TOKEN_FILE",
                &format!("{TOKENS_DIR}/{TELEMETRY_TOKEN_FILE}"),
            ),
            env("SCENE_SUPERVISOR_PODINFO_DIR", PODINFO_DIR),
        ];
        if let Some(url) = &self.telemetry_url {
            supervisor_env.push(env("SCENE_SUPERVISOR_TELEMETRY_URL", url));
        }
        let supervisor = Container {
            name: SUPERVISOR.into(),
            image: Some(self.supervisor_image.clone()),
            env: Some(supervisor_env),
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
                mount("tokens", TOKENS_DIR, true),
                mount("podinfo", PODINFO_DIR, true),
            ]),
            ..Default::default()
        };
        let token = |audience: &str, path: &str| VolumeProjection {
            service_account_token: Some(ServiceAccountTokenProjection {
                audience: Some(audience.into()),
                expiration_seconds: Some(TOKEN_EXPIRATION_SECS),
                path: path.into(),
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
        let volumes = vec![
            Volume {
                name: "control".into(),
                empty_dir: Some(EmptyDirVolumeSource {
                    medium: None,
                    size_limit: Some(Quantity("1Mi".into())),
                }),
                ..Default::default()
            },
            Volume {
                name: "engine-tmp".into(),
                empty_dir: Some(EmptyDirVolumeSource {
                    medium: None,
                    size_limit: Some(Quantity("256Mi".into())),
                }),
                ..Default::default()
            },
            Volume {
                name: "tokens".into(),
                projected: Some(ProjectedVolumeSource {
                    sources: Some(vec![
                        token(MINT_AUDIENCE, MINT_TOKEN_FILE),
                        token(TELEMETRY_AUDIENCE, TELEMETRY_TOKEN_FILE),
                    ]),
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
                                field("name", "metadata.name"),
                                field("uid", "metadata.uid"),
                            ]),
                        }),
                        ..Default::default()
                    }]),
                    default_mode: Some(0o440),
                }),
                ..Default::default()
            },
        ];
        Pod {
            metadata: ObjectMeta {
                name: Some(assignment.pod_name()),
                namespace: Some(self.namespace.clone()),
                labels: Some(assignment.labels()),
                annotations: Some(assignment.annotations()),
                ..Default::default()
            },
            spec: Some(PodSpec {
                containers: vec![engine, supervisor],
                volumes: Some(volumes),
                service_account_name: Some(self.service_account.clone()),
                automount_service_account_token: Some(false),
                enable_service_links: Some(false),
                host_network: Some(false),
                host_pid: Some(false),
                host_ipc: Some(false),
                // An engine crash restarts in place (a new `engineStart`); a supervisor that
                // exits 0 (the scene was superseded) completes the pod.
                restart_policy: Some("OnFailure".into()),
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

/// What reconciliation does with a pod, from its status alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Running,
    Terminating,
    /// The supervisor exited 0 (the scene was superseded).
    Completed,
    /// The pod failed, or its containers restarted past the budget.
    Failed,
}

pub fn health(pod: &Pod, restart_budget: i32) -> Health {
    if pod.metadata.deletion_timestamp.is_some() {
        return Health::Terminating;
    }
    let status = pod.status.as_ref();
    match status.and_then(|s| s.phase.as_deref()) {
        Some("Succeeded") => return Health::Completed,
        Some("Failed") => return Health::Failed,
        _ => {}
    }
    let containers = status
        .and_then(|s| s.container_statuses.as_deref())
        .unwrap_or_default();
    let restarts: i32 = containers.iter().map(|c| c.restart_count).sum();
    if restarts > restart_budget {
        return Health::Failed;
    }
    // Under `OnFailure` a container that exited 0 is not restarted: the supervisor's exit 0 is
    // the scene's end; an engine that exited 0 alone (its stdin closed by a failing
    // supervisor) cannot run again.
    let clean = |name: &str| {
        containers
            .iter()
            .any(|c| c.name == name && exited_cleanly(c))
    };
    if clean(SUPERVISOR) {
        return Health::Completed;
    }
    if clean(ENGINE) {
        return Health::Failed;
    }
    Health::Running
}

fn exited_cleanly(c: &ContainerStatus) -> bool {
    c.state
        .as_ref()
        .and_then(|s| s.terminated.as_ref())
        .is_some_and(|t| t.exit_code == 0)
}

pub fn container_status<'a>(pod: &'a Pod, name: &str) -> Option<&'a ContainerStatus> {
    pod.status
        .as_ref()?
        .container_statuses
        .as_ref()?
        .iter()
        .find(|c| c.name == name)
}

pub fn container_image<'a>(pod: &'a Pod, name: &str) -> Option<&'a str> {
    pod.spec
        .as_ref()?
        .containers
        .iter()
        .find(|c| c.name == name)?
        .image
        .as_deref()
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

    /// Idempotent: a pod already gone is success.
    pub async fn delete(&self, name: &str) -> kube::Result<()> {
        self.api
            .delete_opt(name, &DeleteParams::default())
            .await
            .map(|_| ())
    }

    /// Sets or clears `room-empty-since` (a merge patch: the other annotations are untouched).
    pub async fn set_empty_since(
        &self,
        name: &str,
        since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> kube::Result<()> {
        let value = since.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let patch = serde_json::json!({
            "metadata": { "annotations": { ANNOTATION_ROOM_EMPTY_SINCE: value } }
        });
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
    fn the_engine_holds_no_credentials() {
        let pod = template().pod(&assignment());
        let spec = pod.spec.as_ref().unwrap();
        assert_eq!(spec.automount_service_account_token, Some(false));
        let engine = &spec.containers[0];
        assert_eq!(engine.name, ENGINE);
        let mounts: Vec<_> = engine
            .volume_mounts
            .as_ref()
            .unwrap()
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        assert_eq!(mounts, ["control", "engine-tmp"]);
        assert_eq!(
            engine.args.as_ref().unwrap(),
            &[
                "--orchestrated",
                "--scene-threads",
                "2",
                "--catalyst",
                "https://node.example.org"
            ]
        );
        let supervisor = &spec.containers[1];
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
        assert_eq!(mint.expiration_seconds, Some(600));
    }

    #[test]
    fn containers_are_hardened_and_sized() {
        let pod = template().pod(&assignment());
        let spec = pod.spec.unwrap();
        for c in &spec.containers {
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
        assert_eq!(spec.restart_policy.as_deref(), Some("OnFailure"));
    }

    fn with_status(statuses: Vec<ContainerStatus>, phase: &str) -> Pod {
        Pod {
            status: Some(PodStatus {
                phase: Some(phase.into()),
                container_statuses: Some(statuses),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn container(name: &str, restarts: i32, exit: Option<i32>) -> ContainerStatus {
        ContainerStatus {
            name: name.into(),
            restart_count: restarts,
            state: exit.map(|code| ContainerState {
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
    fn health_reads_restarts_and_exits() {
        let running = with_status(
            vec![container(ENGINE, 3, None), container(SUPERVISOR, 3, None)],
            "Running",
        );
        assert_eq!(health(&running, 6), Health::Running);
        let over = with_status(
            vec![container(ENGINE, 4, None), container(SUPERVISOR, 3, None)],
            "Running",
        );
        assert_eq!(health(&over, 6), Health::Failed);
        let done = with_status(
            vec![
                container(ENGINE, 0, None),
                container(SUPERVISOR, 0, Some(0)),
            ],
            "Running",
        );
        assert_eq!(health(&done, 6), Health::Completed);
        let orphaned = with_status(
            vec![
                container(ENGINE, 0, Some(0)),
                container(SUPERVISOR, 1, None),
            ],
            "Running",
        );
        assert_eq!(health(&orphaned, 6), Health::Failed);
        let crashed = with_status(vec![container(ENGINE, 0, Some(1))], "Running");
        assert_eq!(health(&crashed, 6), Health::Running);
        assert_eq!(health(&with_status(vec![], "Failed"), 6), Health::Failed);
    }
}
