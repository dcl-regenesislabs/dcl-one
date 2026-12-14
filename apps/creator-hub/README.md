# Decentraland Creator Hub Monorepo

[![CI Status](https://github.com/decentraland/dcl-one/actions/workflows/creator-hub-ci.yml/badge.svg)](https://github.com/decentraland/dcl-one/actions/workflows/creator-hub-ci.yml) [![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE) [![Node Version](https://img.shields.io/badge/node-%3E%3D22.x-brightgreen.svg)](https://nodejs.org/) [![Made for Decentraland](https://img.shields.io/badge/Made%20for-Decentraland-ff0099.svg)](https://decentraland.org/)

## Table of Contents

- [🏗️ Project Structure](#️-project-structure)
- [🚀 Quick Start](#-quick-start)
  - [Prerequisites](#prerequisites)
  - [Initial Setup](#initial-setup)
- [📋 Makefile Commands](#-makefile-commands)
  - [Setup Commands](#setup-commands)
  - [Build Commands](#build-commands)
  - [Development Commands](#development-commands)
  - [Dependency Management](#dependency-management)
  - [Cleanup Commands](#cleanup-commands)
- [🔧 Package Scripts](#-package-scripts)
  - [Asset Packs Scripts](#asset-packs-scripts)
  - [Inspector Scripts](#inspector-scripts)
  - [Creator Hub Scripts](#creator-hub-scripts)
- [🔄 CI/CD Workflow](#-cicd-workflow)
  - [Main CI Workflow (ci.yml)](#main-ci-workflow-ciyml)
  - [Test Workflow (tests.yml)](#test-workflow-testsyml)
  - [Asset Packs Workflow (asset-packs.yml)](#asset-packs-workflow-asset-packsyml)
  - [Inspector Workflow (inspector.yml)](#inspector-workflow-inspectoryml)
  - [Creator Hub Workflow (creator-hub.yml)](#creator-hub-workflow-creator-hubyml)
- [🏗️ Architecture](#️-architecture)
  - [Monorepo Structure](#monorepo-structure)
  - [Dependency Management](#dependency-management-1)
  - [Protocol Buffers](#protocol-buffers)
- [🧪 Testing](#-testing)
  - [Unit Tests](#unit-tests)
  - [End-to-End Tests](#end-to-end-tests)
  - [Test Structure](#test-structure)
- [🚀 Development Workflow](#-development-workflow)
  - [Typical Development Flow](#typical-development-flow)
  - [Local Development with Asset Packs](#local-development-with-asset-packs)
  - [Launch Build Locally](#launch-build-locally)
  - [Code Quality](#code-quality)
- [📦 Publishing](#-publishing)
  - [Asset Packs Package](#asset-packs-package)
  - [Inspector Package](#inspector-package)
  - [Creator Hub App](#creator-hub-app)
  - [Release Strategy](#release-strategy)
  - [Versioning](#versioning)
  - [Asset Distribution](#asset-distribution)
- [🔧 Troubleshooting](#-troubleshooting)
  - [Common Issues](#common-issues)
  - [Getting Help](#getting-help)
- [🤝 Contributing](#-contributing)
- [📚 Additional Resources](#-additional-resources)
- [📄 License](#-license)

This monorepo contains the Decentraland Creator Hub ecosystem, consisting of three main packages:

- **`@dcl/asset-packs`** - Curated collections of 3D assets and Smart Items for Decentraland scenes
- **`@dcl/inspector`** - A web-based 3D scene inspector for Decentraland
- **`creator-hub`** - An Electron-based desktop application for creating and managing Decentraland scenes

## 🏗️ Project Structure

```
creator-hub/
├── packages/
│   ├── asset-packs/         # Asset packs and Smart Items
│   │   ├── packs/          # Asset pack definitions
│   │   ├── src/            # Runtime library
│   │   ├── scripts/        # Build and upload scripts
│   │   └── bin/            # Built SDK7 runtime
│   ├── inspector/           # Web-based 3D inspector
│   │   ├── src/            # Source code
│   │   ├── public/         # Built assets
│   │   └── test/           # Tests
│   └── creator-hub/         # Electron desktop application
│       ├── main/           # Main Electron process
│       ├── preload/        # Preload scripts
│       ├── renderer/       # React frontend
│       ├── shared/         # Shared utilities
│       ├── devtools-frontend/ # DevTools frontend (fetched, gitignored)
│       └── e2e/            # End-to-end tests
├── (CI: dcl-one's .github/workflows/creator-hub-*.yml)
├── Makefile                # Build and development commands
└── package.json           # Root package configuration
```

## 🚀 Quick Start

### Prerequisites

Before starting, ensure you have the following installed:

- **Node.js** 22.x or higher ([Download](https://nodejs.org/))
- **pnpm**, at the version `package.json` pins (`corepack enable` provides it)
- **Git** ([Download](https://git-scm.com/downloads))
- **Docker** (optional, required for local asset-packs content server development)

### Initial Setup

1. **Clone the repository:**

   ```bash
   gh repo clone decentraland/dcl-one && cd dcl-one/apps/creator-hub
   git lfs pull --include 'apps/creator-hub/packages/asset-packs/packs/**'
   ```

2. **Install dependencies and initialize the project:**

   ```bash
   make init
   ```

   This command will:

   - Install all dependencies for the monorepo and sub-packages
   - Download and install Protocol Buffers compiler
   - Fetch the pinned DevTools frontend (`packages/creator-hub/devtools-frontend`)
   - Generate TypeScript definitions from `.proto` files
   - Build all packages, including the Bevy renderer engine bundle and the
     Bevy editor-agent scene (see below) — the first `make init` is a bit slower
     because it also installs + builds `packages/inspector/agents/bevy`, which is
     a separate SDK7 project with its own `node_modules`

3. **(Optional, for AI agents) Install the third-party agent skills:**

   ```bash
   make install-skills
   ```

   This restores the skills pinned in `skills-lock.json` into `.agents/skills/`
   and links them into `.claude/skills/`, where Claude Code loads them.

### Testing the Bevy renderer

The inspector can render a scene with the **Bevy engine** as an alternative to
the default Babylon renderer. It ships in the app after a normal `make init` /
`make build` — no extra steps to set it up. To try it:

1. Open a scene in the Creator Hub.
2. Go to **Settings → Editor → Scene renderer** and choose **Bevy**.
3. The editor reloads and renders the scene in the Bevy engine.

Notes for reviewers:

- Switching back to **Babylon** in the same setting restores the default renderer.
- Bevy is wired end to end: the scene renders, inspector edits forward into the
  engine, viewport pick works, the translate / rotate / scale gizmos work, and
  drag-dropped assets place under the cursor, and a free-fly editor camera
  (⋮ menu / Shift+C) supports focus-on-entity (F / double-click)
  and reset (Space). Known gaps (expected, not bugs — Bevy feature parity is in
  progress): the scene-metrics panel and minimap, animator clip dropdowns, and
  3D spawn-point handles. Pick may select a model's collider rather than its
  visible mesh on scenes that split the two.
- If you change any code under `packages/inspector` (including the Bevy agent),
  rerun `make build-inspector` — the app serves a **prebuilt** inspector bundle,
  so running the Creator Hub in watch mode (`cd packages/creator-hub && pnpm run
  start`) does not hot-reload inspector changes.

  To get live reload instead, point the app at the inspector's own dev server by
  setting the **same** `VITE_INSPECTOR_PORT` on both sides:

  ```bash
  # terminal 1 — inspector dev server, pinned to that port
  cd packages/inspector && VITE_INSPECTOR_PORT=8123 pnpm run start
  # terminal 2 — the app, pointing its iframe there
  cd packages/creator-hub && VITE_INSPECTOR_PORT=8123 pnpm run start
  ```

  This works for Bevy as well as Babylon: the dev server fronts esbuild with a
  proxy that adds the cross-origin isolation headers the engine's
  SharedArrayBuffer needs, and rewrites the editor-agent realm manifest to its
  own origin — the two things the app's own inspector server does. Leave
  `VITE_INSPECTOR_PORT` unset and the port is random, which is why it has to be
  pinned to be usable as an iframe target.

  The Bevy **agent** is a separate SDK7 project, but you don't have to remember
  that: the inspector's `copy-bevy-agent` step (part of both `start` and `build`)
  rebuilds `agents/bevy` whenever its sources are newer than its bundle. Note a
  running watch server does NOT re-run it — restart `pnpm run start` (or run `make
  build-bevy-agent`) after an agent change.
- **AI sharing against a local service.** The service that stores shared AI
  conversations (Assistant Insights, in the private dcl-two repository) runs on
  a laptop with `make dev && make seed` in `services/assistant-insights`. Point
  a dev build at it with one variable; no JSON config to edit and no flag to set:

  ```bash
  cd packages/creator-hub && VITE_AI_SHARING_API_URL=http://localhost:3000 pnpm run start
  ```

  In a dev build it overrides `AI_SHARING_API_URL` and turns the
  `creatorhub-ai-prompt-sharing` flag on (a stored flag override can still turn
  it off). Packaged and release builds ignore it (`renderer/src/lib/aiSharingDevUrl.ts`).

## 📋 Makefile Commands

The project uses a Makefile to manage common development tasks:

### Setup Commands

| Command                | Description                                                        |
| ---------------------- | ------------------------------------------------------------------ |
| `make install`         | Install dependencies for all packages                              |
| `make install-protoc`  | Download and install Protocol Buffers compiler                     |
| `make fetch-devtools`  | Fetch the pinned DevTools frontend (devtools-frontend)             |
| `make protoc`          | Generate TypeScript definitions from `.proto` files                |
| `make init`            | Complete project initialization (clean + install + protoc + build) |
| `make install-skills`  | Install the agent skills pinned in `skills-lock.json`              |

### Build Commands

| Command                     | Description                                              |
| --------------------------- | -------------------------------------------------------- |
| `make build`                | Build all packages (asset-packs, inspector, creator-hub) |
| `make build-asset-packs`    | Build only the asset-packs package                       |
| `make build-inspector`      | Build only the inspector package                         |
| `make build-creator-hub`    | Build only the creator-hub package                       |
| `make validate-asset-packs` | Validate asset-packs assets                              |
| `make upload-asset-packs`   | Upload asset-packs to content server                     |

### Development Commands

| Command          | Description                           |
| ---------------- | ------------------------------------- |
| `make lint`      | Run oxlint across all packages        |
| `make lint-fix`  | Fix oxlint issues automatically       |
| `make format`    | Format code with Prettier             |
| `make typecheck` | Run TypeScript type checking          |
| `make test`      | Run unit tests for all packages       |
| `make test-e2e`  | Run end-to-end tests for all packages |

### Dependency Management

| Command              | Description                     |
| -------------------- | ------------------------------- |
| `make lint-packages` | Check for dependency mismatches |

### Cleanup Commands

| Command           | Description                                 |
| ----------------- | ------------------------------------------- |
| `make clean`      | Remove build artifacts and dist folders     |
| `make deep-clean` | Remove all node_modules and generated files |

## 🔧 Package Scripts

### Asset Packs Scripts

```bash
cd packages/asset-packs

# Development
pnpm run start          # Start SDK7 dev server (port 8001) and watch for changes

# Building
pnpm run build          # Build all (SDK7 scene, library, catalog)
pnpm run build:js       # Build SDK7 scene (bin/index.js)
pnpm run build:lib      # Build TypeScript library
pnpm run build:catalog  # Generate catalog.json

# Asset Management
pnpm run validate       # Validate all assets
pnpm run upload         # Upload assets to content server
pnpm run download       # Download assets from content server

# Type checking
pnpm run typecheck      # Type check the library
```

### Inspector Scripts

```bash
cd packages/inspector

# Development
pnpm run start          # Start in watch mode

# Building
pnpm run build          # Build the inspector

# Testing
pnpm run test           # Run unit tests
pnpm run test:e2e       # Run end-to-end tests

# Type checking
pnpm run typecheck      # Type check the inspector
```

### Creator Hub Scripts

```bash
cd packages/creator-hub

# Development
pnpm run start          # Start in watch mode

# Building
pnpm run build          # Build all parts (main, preload, renderer)
pnpm run build:main     # Build main process
pnpm run build:preload  # Build preload scripts
pnpm run build:renderer # Build renderer (React app)

# Testing
pnpm run test           # Run all tests
pnpm run test:e2e       # Run end-to-end tests
pnpm run test:unit      # Run unit tests

# Type checking
pnpm run typecheck      # Type check all parts
```

## 🔄 CI/CD Workflow

The project uses GitHub Actions with a sophisticated CI/CD pipeline:

### Main CI Workflow (`ci.yml`)

The main workflow orchestrates all CI processes and runs on:

- Push to `main` branch
- Pull requests

**Workflow Steps:**

1. **Lint** - Code formatting and linting
2. **Typechecking** - TypeScript type checking
3. **Tests** - Unit and end-to-end tests
4. **Drop Pre-release** - Create pre-release artifacts
5. **Asset Packs Build** - Build, validate, and publish asset-packs package
6. **Inspector Build** - Build and publish inspector package (depends on asset-packs)
7. **Creator Hub Build** - Build the creator hub; publish it only on a release run

A run on `main` publishes the installers only when the merged pull request has the `release:creator-hub` label, or when a manual run on `main` sets `release`. Every other run builds the unsigned test installers.

### Test Workflow (`tests.yml`)

Runs comprehensive testing:

- **Unit Tests** - Runs on Ubuntu with Node.js 22
- **E2E Tests** - Runs on macOS and Windows with Playwright
- **Cross-platform Testing** - Tests both packages

### Asset Packs Workflow (`asset-packs.yml`)

Handles asset-packs package deployment:

- Validates all assets
- Builds the asset-packs package
- Publishes to npm (main branch only)
- Uploads assets to S3 CDN (dev and prod environments)
- Creates GitHub releases with release notes

### Inspector Workflow (`inspector.yml`)

Handles inspector package deployment:

- Builds the inspector package (depends on asset-packs)
- Publishes to S3 for branch previews
- Deploys to GitHub Pages
- Publishes to npm (main branch only)
- Creates GitHub releases with release notes

### Creator Hub Workflow (`creator-hub.yml`)

Handles desktop application builds:

- **Multi-platform Builds** - macOS, Windows and Linux (x64 AppImage and deb), for Ubuntu 22.04 and later or any system with glibc 2.35 and later
- **Code Signing** - Automatic code signing for macOS and Windows
- **Notarization** - macOS notarization
- **Artifact Distribution** - Uploads to S3 and GitHub releases
- **PR Testing** - Provides download links for PR testing; a pull request builds the macOS, Windows and Linux installers only with the `ci:desktop` label, and the Linux installers alone with the `ci:linux` label (label, then push or reopen)

## 🏗️ Architecture

### Monorepo Structure

The project uses a pnpm workspace (`pnpm-workspace.yaml`) to manage the monorepo:

```yaml
packages:
  - packages/*
  - packages/inspector/agents/protocol
```

### Dependency Management

- `make lint-packages` checks that the packages agree on the version of each dependency they share
- Shared dependencies are defined in the root `package.json`
- Package-specific dependencies are in each package's `package.json`
- The `@dcl/inspector` and `@dcl/asset-packs` dependencies are local packages, so that check skips them

### Protocol Buffers

The Inspector package uses Protocol Buffers for data layer communication:

- `.proto` files are in `packages/inspector/src/lib/data-layer/proto/`
- Generated TypeScript files are in `packages/inspector/src/lib/data-layer/proto/gen/`
- Use `make protoc` to regenerate after `.proto` changes

For a detailed guide to how the three packages connect and communicate at runtime, see [`docs/architecture.md`](docs/architecture.md).

## 🧪 Testing

### Unit Tests

- **Creator Hub**: Uses Vitest for main, preload, renderer, and shared tests
- **Inspector**: Uses Vitest for unit tests
- Run with `make test` or `pnpm run test` in individual packages

### End-to-End Tests

- **Creator Hub**: Uses Playwright for Electron app testing
- **Inspector**: Uses Playwright for web app testing
- Run with `make test-e2e`
- Tests automatically build the applications before running

### Test Structure

```
packages/creator-hub/e2e/          # Creator Hub E2E tests
packages/inspector/test/e2e/       # Inspector E2E tests
```

## 🚀 Development Workflow

### Typical Development Flow

1. **Start Development:**

   ```bash
   make init                    # Initial setup
   cd packages/creator-hub
   pnpm run start               # Start creator hub in watch mode
   ```

2. **In another terminal:**

   ```bash
   cd packages/inspector
   pnpm run start               # Start inspector in watch mode
   ```

3. **Before Committing:**
   - Lint, format & typecheck will be run automatically

### Local Development with Asset Packs

To develop with local asset-packs integration (for testing new assets or Smart Items):

1. **Initial setup:**

   ```bash
   make init  # Sets up entire monorepo
   ```

2. **Start asset-packs SDK7 dev server:**

   ```bash
   cd packages/asset-packs
   pnpm run start  # Starts SDK7 server on port 8001
   ```

3. **In another terminal, start docker content server:**

   ```bash
   cd packages/asset-packs
   docker-compose up  # Starts content server on port 9000
   ```

4. **In another terminal, upload assets to local content server:**

   ```bash
   cd packages/asset-packs
   pnpm run upload  # Uploads assets to http://localhost:9000
   ```

5. **In another terminal, start inspector dev server:**

   ```bash
   cd packages/inspector
   pnpm start  # Starts on port 8000
   ```

6. **In another terminal, start Creator Hub:**

   ```bash
   cd packages/creator-hub
   cp .env.example .env  # First time only
   # Edit .env and update VITE_ASSET_PACKS_JS_PATH with your absolute path
   pnpm start  # Starts on default port
   ```

7. **Configure environment variables in `packages/creator-hub/.env`:**
   ```bash
   VITE_INSPECTOR_PORT=8000
   VITE_ASSET_PACKS_CONTENT_URL=http://localhost:9000/asset-packs
   VITE_ASSET_PACKS_JS_PORT=8001
   VITE_ASSET_PACKS_JS_PATH=/absolute/path/to/creators-hub/packages/asset-packs/bin/index.js
   ```

Now Creator Hub will use:

- Local inspector on port 8000
- Local asset-packs SDK7 runtime on port 8001
- Local content server for assets on port 9000

For inspector-only development with local asset-packs, see [Inspector README](packages/inspector/README.md#local-development-with-asset-packs).

### Launch Build Locally

To launch build locally on macOS, you may need to remove quarantine attributes:

```bash
xattr -c /Applications/Decentraland\ Creator\ Hub.app/
```

**Note**: This command is necessary on macOS to bypass Gatekeeper when running locally built versions. This issue doesn't occur with officially signed releases.

### Code Quality

- **oxlint** - Code linting with custom rules
- **Prettier** - Code formatting
- **TypeScript** - Static type checking

## 📦 Publishing

### Asset Packs Package

- Automatically published to npm on main branch
- Assets uploaded to prod S3 CDN on main branch
- PR builds available for testing (npm package only)
- **Dev CDN uploads**: Triggered manually by org members commenting `/upload-assets` on PRs
- **GitHub Releases**: Always marked as pre-releases to avoid confusion with electron-updater

### Inspector Package

- Automatically published to npm on main branch
- PR builds available for testing
- GitHub Pages deployment for web previews
- **GitHub Releases**: Always marked as pre-releases to avoid confusion with electron-updater

### Creator Hub App

- Multi-platform builds (macOS, Windows, Linux)
- Code signed and notarized
- Distributed via GitHub releases and S3
- PR builds available for testing
- **GitHub Releases**: Always marked as pre-releases for later manual release when updated to "latest"

### Release Strategy

The project uses a specific release strategy to ensure electron-updater works correctly:

- **Creator Hub releases** are created as pre-release and when ready, they should be marked as "latest" on GitHub, allowing the Electron app to automatically detect and download updates
- **Other packages (Asset Packs, Inspector)** are ALWAYS marked as pre-releases to prevent electron-updater from accidentally downloading the wrong package type
- This separation ensures that users only get Creator Hub app updates through the auto-update mechanism

### Versioning

A release run picks the next Creator Hub version from the commits since the last `creator-hub@X.Y.Z` tag that touch the app's paths: `apps/creator-hub` and the `library/ui`, `library/shop` and `library/web-core` paths that the renderer bundles (`change_path` in `creator-hub-desktop.yml`):

- a commit whose subject or body starts with `major:` or `breaking:` (lowercase; the scopes `(creator-hub)` and `(desktop)` are also accepted before the colon) raises the major version (`0.61.0` → `1.0.0`);
- one whose subject or body starts with `minor` or `feat` raises the minor version;
- anything else raises the patch version.

The conventional forms don't raise the major version: `feat!:` matches the minor pattern, and a `BREAKING CHANGE:` footer is not at the start of the body. To release a new major version, merge a pull request whose squash title starts with `major:`, then start the release run. The run publishes the installers as a pre-release; installed apps update to it only after `creator-hub-promote.yml` makes it Latest.

The npm packages `@dcl/inspector` and `@dcl/asset-packs` pick their versions the same way from their own paths and tags, except that only a commit whose subject or body starts with `major(inspector):` or `major(asset-packs):` raises their major version. A `major:` title for the app leaves them on their current major version, and a `major(inspector):` or `major(asset-packs):` title leaves the app on its current major version. Each inspector release on `main` takes the newest `@dcl/asset-packs` as its dependency (`creator-hub-inspector.yml`), in a patch release when only the pack changed. A `major(asset-packs):` change that also breaks the users of `@dcl/inspector` needs a commit body that starts with `major(inspector):`.

### Asset Distribution

Asset Packs follows a controlled deployment model:

**Production CDN:**

- Every merge to `main` automatically uploads assets to prod S3 CDN
- Prod CDN: `https://builder-items.decentraland.org/contents/:hash`
- Assets are immediately available after merging, matching the npm package release cycle

**Development CDN:**

- Dev uploads are triggered manually by commenting `/upload-assets` on a PR
- Only organization members can trigger uploads
- Dev CDN: `https://builder-items.decentraland.zone/contents/:hash`
- This prevents conflicts between multiple PRs and reduces unnecessary CI runs
- Assets are content-addressed (hashed), ensuring immutability and cache correctness

## 🔧 Troubleshooting

### Common Issues

#### Port Conflicts

If you encounter errors about ports already in use:

```bash
# Check what's using a port (macOS/Linux)
lsof -i :8000  # Inspector default port
lsof -i :8001  # Asset packs dev server
lsof -i :9000  # Content server

# On Windows (PowerShell)
netstat -ano | findstr :8000
```

**Solution**: Either stop the conflicting process or configure different ports via environment variables.

#### Permission Errors

**macOS Gatekeeper Issues**:

```bash
xattr -c /Applications/Decentraland\ Creator\ Hub.app/
```

#### Build Failures

**Clean and Rebuild**:

```bash
make deep-clean  # Remove all node_modules and build artifacts
make init        # Fresh install and build
```

**Protocol Buffer Issues**:

```bash
make install-protoc  # Reinstall protoc
make protoc          # Regenerate proto files
```

**Node Version Mismatch**:

```bash
node --version  # Should be 22.x or higher
```

Use [nvm](https://github.com/nvm-sh/nvm) to manage Node.js versions:

```bash
nvm install 22
nvm use 22
```

#### Docker Issues (Asset Packs)

**Docker Not Running**:

```bash
# Ensure Docker Desktop is running
docker ps  # Should list containers without error
```

**Port 9000 Already in Use**:

```bash
# Change the port in docker-compose.yml or stop the conflicting service
docker-compose down
```

#### Development Server Issues

**Inspector Not Loading**:

- Verify WebSocket URL is correct
- Check browser console for errors
- Ensure CLI server is running with `--data-layer` flag

**Asset Packs Not Showing**:

- Verify `VITE_ASSET_PACKS_CONTENT_URL` is set correctly
- Check that assets were uploaded to the content server
- Clear browser cache

**Hot Reload Not Working**:

```bash
# Restart the development server
# If using multiple terminals, restart all dev servers
```

#### TypeScript Errors

**Type Errors After Update**:

```bash
make typecheck  # Check all packages
pnpm --filter @dcl/inspector run typecheck  # Specific package
```

**Missing Types**:

```bash
pnpm add --save-dev @types/package-name
```

### Getting Help

If you're still experiencing issues:

1. **Search Existing Issues**: [GitHub Issues](https://github.com/decentraland/dcl-one/issues)
2. **Ask the Community**: [Decentraland Discord](https://dcl.gg/discord)
3. **Create a New Issue**: Use our [new issue](https://github.com/decentraland/dcl-one/issues/new)

## 🤝 Contributing

1. Fork the repository
2. Create a feature branch
3. Make your changes
4. Submit a pull request

For detailed contribution guidelines, see [CONTRIBUTING.md](CONTRIBUTING.md).

The CI pipeline will automatically:

- Lint, format & typecheck
- Run all tests
- Build all packages
- Provide testing artifacts for review
- Deploy preview versions

## 📚 Additional Resources

- [Asset Packs Documentation](packages/asset-packs/README.md)
- [Inspector Documentation](packages/inspector/README.md)
- [Creator Hub Documentation](packages/creator-hub/README.md)
- [Contributing Guidelines](CONTRIBUTING.md)
- [Decentraland Documentation](https://docs.decentraland.org/)

## 📄 License

This monorepo contains multiple packages with different licenses:

- **Root & Creator Hub**: [MIT License](LICENSE)
- **@dcl/inspector**: Apache License 2.0
- **@dcl/asset-packs**: ISC License

See individual package directories for specific license details.

---

Made with ❤️ by the Decentraland community
