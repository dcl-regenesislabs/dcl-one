{ pkgs, catalyst, cast-bot, message-router, multiplayer, scene-insights, sites, gateway, nginx, revision }:
let
  inherit (pkgs) lib;
  inherit (import ./layered.nix { inherit pkgs revision; }) labels image stream;
  # Sites for a deployment whose Shop settles credits through dcl-one's own CreditsManager on
  # Polygon (services/catalyst/shop/src/policy_entry.rs DCL_ONE_POLYGON_MANAGER); the plain
  # `sites` keeps the registry's manager. Defined here, not in infra/packages, so the plain
  # build and the Bevy artifact's inputs stay as they are.
  sitesPolygonCredits = sites.override {
    shopSettlement = { chainId = 137; creditsManager = "0xe21289022b9324f9b9145a91ee59297ceb040c06"; };
  };
  sitesConfig = package: {
    Entrypoint = [ "${lib.getExe package}" ];
    Env = [
      "HOME=/data" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt"
      "PATH=${lib.makeBinPath [ pkgs.nodejs-slim_26 ]}:/bin"
      "HOST=0.0.0.0" "PORT=5212" "NODE_ENV=production" "SITES_STATE_DIR=/data"
      "COMMIT_HASH=${revision}"
    ];
    ExposedPorts."5212/tcp" = { };
  };
  # Retain only the self-contained error document from the same Sites build.
  # The API image needs neither the Node runtime nor the rest of the web client.
  siteErrorDocument = pkgs.runCommand "foundation-site-error-document" { } ''
    install -Dm444 ${sites.app}/build/client/errors/404.html "$out/share/dcl-one/sites/404.html"
  '';
  # `serve` starts one `cast-bot` per Cast presentation (CAST_BOT_BIN); the image carries it beside
  # the node, which never links it (docs/adr/2026-11-17-cast-presenter-bot-process.md). The
  # community chat message router runs as its own container from this image, with the entrypoint
  # /bin/catalyst-message-router (docs/adr/2026-11-18-community-chat-message-router.md).
  apis = build: build "foundation-apis" [ catalyst message-router siteErrorDocument ] {
    Entrypoint = [ "${lib.getExe catalyst}" ];
    Cmd = [ "serve" ];
    Env = [
      "CAST_BOT_BIN=${lib.getExe cast-bot}"
      "HOME=/data" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt"
      "HTTP_SERVER_HOST=0.0.0.0" "HTTP_SERVER_PORT=5210"
      "STORAGE_ROOT_FOLDER=/data/content" "AB_CDN_CACHE_DIR=/data/ab-cdn"
      "PROFILE_IMAGES_CACHE_DIR=/data/profile-images" "BVIMPOSTERS_STORE_ROOT=/data/imposters"
      "COMMIT_HASH=${revision}"
    ];
    ExposedPorts."5210/tcp" = { };
  };
  web = build: build "foundation-sites" sites (sitesConfig sites);
  # The same Sites image built for dcl-one's Polygon CreditsManager (`sitesPolygonCredits` above),
  # labelled with the settlement it carries.
  webPolygonCredits = build: build "foundation-sites-polygon-credits" sitesPolygonCredits
    (sitesConfig sitesPolygonCredits // {
      Labels = labels // {
        "org.decentraland.shop.settlement-chain-id" = toString sitesPolygonCredits.shopSettlement.chainId;
        "org.decentraland.shop.credits-manager" = sitesPolygonCredits.shopSettlement.creditsManager;
      };
    });
in {
  image-gateway = image "foundation-gateway" gateway {
    Entrypoint = [ "${lib.getExe gateway}" ];
    Env = [
      "HOME=/data" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt"
      "PATH=${lib.makeBinPath [ pkgs.python3 nginx ]}"
    ];
    ExposedPorts."8080/tcp" = { };
    StopSignal = "SIGQUIT";
  };
  # Its own image: the controller runs in the cluster beside the scene pods, never from the APIs
  # image (docs/adr/2026-11-28-multiplayer-pod-per-scene.md).
  image-multiplayer = image "foundation-multiplayer" multiplayer {
    Entrypoint = [ "${lib.getExe multiplayer}" ];
    ExposedPorts = { "5213/tcp" = { }; "5009/tcp" = { }; };
  };
  # Its own image: the insights API scales apart from the node and holds only the telemetry
  # store's reader password (docs/adr/2026-11-29-scene-insights-server.md).
  image-scene-insights = image "foundation-scene-insights" scene-insights {
    Entrypoint = [ "${lib.getExe scene-insights}" ];
    # 5000 the API, 5001 its health probes.
    ExposedPorts = { "5000/tcp" = { }; "5001/tcp" = { }; };
  };
  image-apis = apis image;
  image-sites = web image;
  image-sites-polygon-credits = webPolygonCredits image;
  image-apis-stream = apis stream;
  image-sites-stream = web stream;
  image-sites-polygon-credits-stream = webPolygonCredits stream;
  # Its compiled app, saved with the plain one in the `sites-app` image cache (tooling/image-cache.py).
  sites-app-polygon-credits = sitesPolygonCredits.app;
  # The hosted component gallery the Sites image serves under /ui-gallery/, its own image cache entry.
  ui-gallery = sites.uiGallery;
}
