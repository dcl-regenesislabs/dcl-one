//! Command line and environment. Every path and port is configurable; the defaults are the
//! paths the scene pod's spec mounts.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

use crate::telemetry::limiter::Limits;

#[derive(Parser, Debug, Clone)]
#[command(name = "catalyst-scene-supervisor", about = "Scene pod supervisor")]
pub struct Cli {
    /// The downward API file holding the pod's annotations.
    #[arg(
        long,
        env = "SCENE_ANNOTATIONS_PATH",
        default_value = "/etc/scene-pod/annotations"
    )]
    pub annotations: PathBuf,

    /// The volume shared with the engine container: `ctl.in` and `ctl.out`.
    #[arg(long, env = "SCENE_CONTROL_DIR", default_value = "/run/scene-control")]
    pub control_dir: PathBuf,

    /// The count of engine starts (the mint's `engineStart`). It must outlive supervisor
    /// restarts within the pod; the engine container need not mount it.
    #[arg(
        long,
        env = "SCENE_ENGINE_STARTS_PATH",
        default_value = "/run/scene-supervisor/engine-starts"
    )]
    pub starts_path: PathBuf,

    /// The controller's mint endpoint, `.../internal/multiplayer-hosting/v1/credentials`.
    #[arg(long, env = "MINT_URL")]
    pub mint_url: url::Url,

    /// The projected token with audience `multiplayer-hosting-mint`.
    #[arg(
        long,
        env = "MINT_TOKEN_PATH",
        default_value = "/var/run/secrets/tokens/multiplayer-hosting-mint"
    )]
    pub mint_token_path: PathBuf,

    /// The collector's OTLP/HTTP base URL; telemetry export is off when unset.
    #[arg(long, env = "OTEL_EXPORTER_OTLP_ENDPOINT")]
    pub otlp_endpoint: Option<url::Url>,

    /// The projected token with audience `scene-telemetry`.
    #[arg(
        long,
        env = "TELEMETRY_TOKEN_PATH",
        default_value = "/var/run/secrets/tokens/scene-telemetry"
    )]
    pub telemetry_token_path: PathBuf,

    /// `/metrics`, `/health/live` and `/health/ready`.
    #[arg(long, env = "SCENE_SUPERVISOR_BIND", default_value = "0.0.0.0:9090")]
    pub bind: SocketAddr,

    /// The exported `service.name`; the insights queries read this value.
    #[arg(
        long,
        env = "OTEL_SERVICE_NAME",
        default_value = "sdk-multiplayer-server"
    )]
    pub service_name: String,

    /// The exported `service.instance.id`; defaults to the pod name.
    #[arg(long, env = "OTEL_SERVICE_INSTANCE_ID")]
    pub instance_id: Option<String>,

    /// `prd` or `prod` export `deployment.environment=prd`; anything else `dev`.
    #[arg(long, env = "ENV", default_value = "")]
    pub environment: String,

    // Bounded so a full queue and its export body fit the sidecar's 64 MiB.
    #[arg(long, env = "SCENE_LOG_RATE_LINES_PER_SECOND", default_value_t = 50,
          value_parser = clap::value_parser!(u64).range(1..=1_000))]
    pub log_lines_per_second: u64,

    #[arg(long, env = "SCENE_LOG_BURST_LINES", default_value_t = 500,
          value_parser = clap::value_parser!(u64).range(1..=5_000))]
    pub log_burst_lines: u64,

    #[arg(long, env = "SCENE_LOG_RATE_BYTES_PER_SECOND", default_value_t = 65_536,
          value_parser = clap::value_parser!(u64).range(1024..=524_288))]
    pub log_bytes_per_second: u64,

    #[arg(long, env = "SCENE_LOG_BURST_BYTES", default_value_t = 524_288,
          value_parser = clap::value_parser!(u64).range(1024..=4_194_304))]
    pub log_burst_bytes: u64,
}

impl Cli {
    pub fn limits(&self) -> Limits {
        Limits {
            lines_per_second: self.log_lines_per_second,
            burst_lines: self.log_burst_lines,
            bytes_per_second: self.log_bytes_per_second,
            burst_bytes: self.log_burst_bytes,
        }
    }

    pub fn deployment_environment(&self) -> &'static str {
        match self.environment.trim().to_ascii_lowercase().as_str() {
            "prd" | "prod" => "prd",
            _ => "dev",
        }
    }

    pub fn instance_id(&self) -> String {
        self.instance_id
            .clone()
            .filter(|id| !id.trim().is_empty())
            .or_else(|| std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()))
            .unwrap_or_else(|| format!("scene-supervisor:{}", std::process::id()))
    }

    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(self.mint_url.scheme(), "http" | "https"),
            "MINT_URL must be http or https"
        );
        if let Some(url) = &self.otlp_endpoint {
            anyhow::ensure!(
                matches!(url.scheme(), "http" | "https"),
                "OTEL_EXPORTER_OTLP_ENDPOINT must be http or https"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_bounds() {
        let cli = Cli::try_parse_from([
            "s",
            "--mint-url",
            "http://controller:8080/internal/multiplayer-hosting/v1/credentials",
        ])
        .unwrap();
        assert_eq!(cli.limits(), Limits::default());
        assert_eq!(cli.service_name, "sdk-multiplayer-server");
        assert_eq!(cli.deployment_environment(), "dev");
        cli.check().unwrap();
        assert!(
            Cli::try_parse_from([
                "s",
                "--mint-url",
                "http://x/",
                "--log-lines-per-second",
                "0"
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from(["s", "--mint-url", "http://x/", "--log-burst-lines", "5001"])
                .is_err()
        );
        let ftp = Cli::try_parse_from(["s", "--mint-url", "ftp://x/"]).unwrap();
        assert!(ftp.check().is_err());
    }
}
