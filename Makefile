.PHONY: check develop windoctor windoctor-install windoctor-uninstall figma-key-guard owners bevy-web bevy-headless bevy-avatar-render catalyst-build catalyst-test sites-install sites-build

NODE_CRATES = --workspace --exclude dcl-scene-cli --exclude dcl-scene-authoring --exclude dcl-scene-build --exclude dcl-preview-tunnel --exclude dcl-preview-tunnel-protocol --features catalyst/test-support

check:
	bash services/catalyst/scripts/check-module-dag.sh
	python3 tooling/ui_standards.py
	python3 tooling/ui_standards.py --token-floor
	python3 tooling/ui_standards.py --shared-imports
	python3 tooling/ui_standards.py --kit-ceiling
	python3 tooling/ui_standards.py --control-ceiling

# The development environment: on Linux and macOS the Nix development shell (docs/development.md);
# on Windows, windoctor's check of this machine against tooling/versions.toml.
develop:
ifeq ($(OS),Windows_NT)
	$(WINDOCTOR_CHECK)
else
	@command -v nix >/dev/null || { echo "nix is not installed; see docs/development.md" >&2; exit 2; }
	nix develop
endif

# windoctor (tooling/windoctor.ps1 help): on Windows, each tool tooling/versions.toml pins, checked
# on this machine. AREAS="sites e2e" (the [areas] of tooling/versions.toml, or tool names) checks
# only those and the core tools; like DEPS below, AREAS counts only on the command line.
WINDOCTOR = powershell -NoProfile -ExecutionPolicy Bypass -File tooling/windoctor.ps1
WINDOCTOR_CHECK = $(WINDOCTOR) check $(if $(filter command line,$(origin AREAS)),$(AREAS))

windoctor:
ifeq ($(OS),Windows_NT)
	$(WINDOCTOR_CHECK)
else
	@echo "windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)" >&2; exit 2
endif

# Installs the named tools, each after a confirmation: DEPS="a b", or DEPS=all for every missing
# or broken one. Without DEPS it lists the names and installs nothing. YES=1 (or yes, y, true)
# runs the printed commands without asking. DEPS and YES exported in the environment are
# ignored, so only the command line names what to install and skips the confirmation.
windoctor-install:
ifeq ($(OS),Windows_NT)
	$(WINDOCTOR) install $(if $(filter command line,$(origin YES)),$(if $(filter 1 yes y true,$(YES)),--yes)) $(if $(filter command line,$(origin DEPS)),$(DEPS))
else
	@echo "windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)" >&2; exit 2
endif

# Undoes what windoctor-install did for the named tools, DEPS="a b" or DEPS=all: runs the uninstall
# command of each tool it installed and removes the user PATH entries and variables it set, after
# one confirmation (YES=1 skips it). Without DEPS it lists what windoctor installed or changed.
windoctor-uninstall:
ifeq ($(OS),Windows_NT)
	$(WINDOCTOR) uninstall $(if $(filter command line,$(origin YES)),$(if $(filter 1 yes y true,$(YES)),--yes)) $(if $(filter command line,$(origin DEPS)),$(DEPS))
else
	@echo "windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)" >&2; exit 2
endif

# Fails when the private Figma file key (FIGMA_FILE_KEY) or a Figma file URL is in the working tree or
# in origin/main..HEAD. Extra flags through ARGS, e.g. ARGS="--path library/ui/figma/review/review-dist".
figma-key-guard:
	node library/ui/figma/key-guard.mjs $(ARGS)

owners:
	python3 tooling/owners.py

bevy-web:
	$(MAKE) -C apps/bevy-explorer web

bevy-headless:
	$(MAKE) -C apps/bevy-explorer headless

bevy-avatar-render:
	$(MAKE) -C apps/bevy-explorer avatar-render

# The nix shell's prebuilt V8 for catalyst's pin (flake.nix).
ifdef CATALYST_RUSTY_V8_ARCHIVE
catalyst-build catalyst-test: export RUSTY_V8_ARCHIVE := $(CATALYST_RUSTY_V8_ARCHIVE)
endif

catalyst-build:
	cd services/catalyst && cargo build --locked --bin catalyst

catalyst-test:
	tooling/catalyst-test.sh $(NODE_CRATES)

sites-install:
	pnpm --dir apps/bevy-explorer/src/play install --frozen-lockfile
	pnpm --dir apps/sites install --frozen-lockfile

sites-build:
	pnpm --dir apps/sites build
