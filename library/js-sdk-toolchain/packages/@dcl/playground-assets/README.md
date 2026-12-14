# @dcl/playground-assets

Assets package for the Decentraland Playground.

## Overview

This package contains the browser bundle of the SDK built for the Decentraland Playground, a web IDE for writing and previewing scenes. The Playground is not hosted. This repository builds and tests the package with the SDK but does not publish it; the versions on npm were published from `decentraland/js-sdk-toolchain`.

## Development

The assets in this package are automatically built during the monorepo's build process:

```bash
# From the root of the monorepo
make build
```
