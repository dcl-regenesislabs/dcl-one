import {
  auto,
  click,
  computeStats,
  load,
  node,
  outcome,
  route,
  sep,
  state,
} from "./model";
import type { FlowSection } from "./model";

// Each key is a source chip on a section header; its path is the file that implements that part of
// the flow. `pnpm --dir apps/sites check:flowmap` fails when a path no longer exists.
export const MACHINE_PATHS: Record<string, string> = {
  HudApp: "library/ui/apps/hud/App.tsx",
  StartupFlow: "library/ui/apps/hud/features/startup/StartupFlow.tsx",
  LoginSelection: "library/ui/apps/hud/features/startup/LoginSelection.tsx",
  LobbyHome: "library/ui/apps/hud/features/lobby/LobbyHome.tsx",
  sso: "library/explorer-core/features/auth/sso.ts",
  MobileGate: "library/ui/apps/hud/features/gate/MobileGate.tsx",
  BootProgress: "library/ui/apps/hud/features/engine/BootProgress.tsx",
  SceneLoadingOverlay:
    "library/ui/apps/hud/features/session/SceneLoadingOverlay.tsx",
  CrashModal: "library/ui/apps/hud/features/error/CrashModal.tsx",
  "boot.js": "rendering/bevy-explorer/source/deploy/web/engine/boot.js",
  Sidebar: "library/ui/apps/hud/features/sidebar/Sidebar.tsx",
  MainMenuShell: "library/ui/apps/hud/features/menu/MainMenuShell.tsx",
  Chat: "library/ui/apps/hud/features/chat/Chat.tsx",
  Minimap: "library/ui/apps/hud/features/minimap/Minimap.tsx",
  useEngineSession: "library/ui/apps/hud/features/session/useEngineSession.ts",
  BackpackPage: "library/ui/apps/hud/features/backpack/BackpackPage.tsx",
  MePanel: "library/ui/apps/hud/features/sidebar/panels/MePanel.tsx",
  Passport: "library/ui/apps/hud/features/profile/Passport.tsx",
  ProfileCard: "library/ui/apps/hud/features/profileCard/ProfileCard.tsx",
  EventsPage: "library/ui/apps/hud/features/events/EventsPage.tsx",
  PlacesPage: "library/ui/apps/hud/features/places/PlacesPage.tsx",
  MapPage: "library/ui/apps/hud/features/map/MapPage.tsx",
  chatLinkPrompts: "library/ui/apps/hud/features/chat/chatLinkPrompts.tsx",
  "initialize_scene.rs":
    "rendering/bevy-explorer/source/crates/scene_runner/src/initialize_scene.rs",
  "scene_runner/lib.rs":
    "rendering/bevy-explorer/source/crates/scene_runner/src/lib.rs",
  "scene_lod.rs":
    "rendering/bevy-explorer/source/crates/scene_runner/src/scene_lod.rs",
  "imposters/render.rs":
    "rendering/bevy-explorer/source/crates/imposters/src/render.rs",
  "ipfs/download.rs":
    "rendering/bevy-explorer/source/crates/ipfs/src/download.rs",
  FriendsPanel: "library/ui/apps/hud/features/friends/FriendsPanel.tsx",
  CommunitiesPage:
    "library/ui/apps/hud/features/communities/CommunitiesPage.tsx",
  NearbyVoiceWidget: "library/ui/apps/hud/features/voice/NearbyVoiceWidget.tsx",
  NotificationsPanel:
    "library/ui/apps/hud/features/notifications/NotificationsPanel.tsx",
  GiftPicker: "library/ui/apps/hud/features/gifting/GiftPicker.tsx",
  InWorldShop: "library/ui/apps/shop/InWorldShop.tsx",
  CreditsTopUpPanel:
    "library/ui/apps/hud/features/credits/CreditsTopUpPanel.tsx",
  DonatePanel: "library/ui/apps/hud/features/donate/DonatePanel.tsx",
  PhotoModeOverlay:
    "library/ui/apps/hud/features/photoMode/PhotoModeOverlay.tsx",
  SettingsPanel: "library/ui/apps/hud/features/settings/SettingsPanel.tsx",
  SkyboxTime: "library/ui/apps/hud/features/minimap/SkyboxTime.tsx",
  PermissionDialog:
    "library/ui/apps/hud/features/permissions/PermissionDialog.tsx",
  DebugPanel: "library/ui/apps/hud/features/debug/DebugPanel.tsx",
  signOutOfWorld: "library/ui/apps/hud/features/gate/signOutOfWorld.ts",
  exitApplication: "library/ui/apps/hud/features/gate/exitApplication.ts",
};

const PLAY = (o: Parameters<typeof route>[1] = {}) =>
  route("/play", { plain: true, ...o });

export const SECTIONS: FlowSection[] = [
  {
    id: "entry",
    num: "01",
    title: "Start, Sign-in & Lobby",
    machines: ["HudApp", "StartupFlow", "LoginSelection", "LobbyHome", "sso"],
    blurb:
      "/play is a Sites page; the HUD and the engine run together in its /play/app.html frame. The engine starts holding the world, so nothing loads until a destination is picked. A fresh visit gets the start screen; a stored sign-in with more than 24 h left signs in under the splash. Every sign-in lands in the lobby, unless the link names a place.",
    tracks: [
      {
        chain: "arrive",
        items: [
          PLAY({
            sub: "Sites shell \u{B7} HUD + engine in the /play/app.html frame",
          }),
          auto("fresh visit"),
          state("SPLASH", { sub: "animated logo while the engine downloads" }),
          auto("no stored sign-in"),
          state("START", {
            sub: "\u{201C}Welcome to Decentraland!\u{201D} \u{B7} Play as guest \u{B7} Login or signup",
          }),
        ],
        branches: [
          {
            chain: "stored",
            items: [
              auto("stored sign-in, more than 24 h left"),
              state("VERIFYING", {
                busy: true,
                sub: "\u{201C}Verifying your account...\u{201D} \u{B7} Cancel",
              }),
              auto("signed in"),
              state("LOBBY"),
            ],
          },
          {
            chain: "verify-fail",
            items: [
              auto("no answer in 15 s"),
              node("modal", "CONNECTION ERROR", {
                sub: "\u{201C}We couldn\u{2019}t connect to the server.\u{201D} \u{B7} Exit \u{B7} Retry",
              }),
            ],
          },
          {
            chain: "link",
            items: [
              auto("?position \u{B7} ?realm \u{B7} ?world in the link"),
              node("jump", "loading", {
                href: "#boot",
                sub: "signs in, then skips the lobby",
              }),
            ],
          },
          {
            chain: "params",
            chips: true,
            note: "link parameters /play reads; any other opens \u{201C}Unrecognised link parameters\u{201D}",
            items: [
              node("chip", "?realm="),
              node("chip", "?position=x,y"),
              node("chip", "?world=", { sub: "<name>.dcl.eth" }),
              node("chip", "?guest=1", {
                sub: "skips the start screen as a guest",
              }),
              node("chip", "?hud=0", { sub: "hides the HUD" }),
              node("chip", "?fps=1"),
              node("chip", "?preview", {
                sub: "engine flag; the HUD still mounts",
              }),
            ],
          },
        ],
      },
      {
        chain: "guest",
        items: [
          state("START"),
          load(
            "\u{201C}DOWNLOADING\u{2026} N%\u{201D} \u{B7} \u{201C}STARTING\u{2026}\u{201D} while the engine boots",
            {
              label: "Play as guest",
            },
          ),
          outcome("guest signed in", {
            sub: "a guest keeps its name and look across visits",
          }),
        ],
      },
      {
        chain: "login",
        items: [
          state("START"),
          click("Login or signup"),
          state("LOG IN", {
            sub: "\u{201C}Log in or Sign up\u{201D} \u{B7} e-mail (Recommended) \u{B7} Google \u{B7} MetaMask \u{B7} MORE OPTIONS",
          }),
        ],
        branches: [
          {
            chain: "email",
            items: [
              click("NEXT"),
              state("CODE", {
                sub: "\u{201C}Enter verification code\u{201D} \u{B7} six digits, checked as typed",
              }),
              load("code check in the web shell"),
              outcome("signed in", { sub: "an e-mail sign-in lasts 7 days" }),
            ],
          },
          {
            chain: "redirect",
            items: [
              click(
                "Google \u{B7} MetaMask \u{B7} Discord \u{B7} Apple \u{B7} X \u{B7} Coinbase \u{B7} WalletConnect",
              ),
              load("full-page redirect"),
              route("/auth/login", { plain: true, sub: "the Sites auth page" }),
              outcome("back with ?signedIn=1"),
            ],
          },
          {
            chain: "native-code",
            items: [
              auto("desktop app"),
              outcome("code on screen", {
                sub: "\u{201C}Verify this code matches the one in your browser:\u{201D}",
              }),
            ],
          },
        ],
      },
      {
        chain: "welcome",
        items: [
          auto("new account, or terms not accepted on this install"),
          state("LOOK", {
            sub: "\u{201C}Choose a Starting Look\u{201D} \u{B7} BODY TYPE A / B \u{B7} 4 presets",
          }),
          click("CONTINUE"),
          state("NAME", {
            sub: "Username, 1\u{2013}15 \u{B7} terms checkbox gates Jump in",
          }),
          load("profile deploy", { label: "Jump in" }),
          state("LOBBY"),
        ],
      },
      {
        chain: "lobby",
        items: [state("LOBBY", { sub: "engine stage behind a widget board" })],
        branches: [
          {
            chain: "lobby-widgets",
            chips: true,
            note: "lobby widgets",
            items: [
              node("chip", "Jump In Home"),
              node("chip", "Live Events"),
              node("chip", "Upcoming Events"),
              node("chip", "Friends"),
              node("chip", "Jump Back In"),
              node("chip", "Recommended Places"),
              node("chip", "My Communities"),
              node("chip", "Gallery"),
              node("chip", "Go to", { sub: "coordinates or a world" }),
            ],
          },
          {
            chain: "pick",
            items: [
              click("JUMP IN \u{B7} a card \u{B7} Go to"),
              node("jump", "loading", {
                href: "#boot",
                sub: "teleport or realm change releases the held world",
              }),
            ],
          },
          {
            chain: "lobby-edit",
            items: [
              click("Customize lobby layout"),
              outcome("widget layout editor"),
            ],
          },
          {
            chain: "lobby-signout",
            items: [
              click("Sign Out"),
              node("modal", "SIGN OUT?", {
                sub: "\u{201C}You return to the start screen.\u{201D}",
              }),
              outcome("start screen"),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "boot",
    num: "02",
    title: "Gates, Loading & Recovery",
    machines: [
      "MobileGate",
      "BootProgress",
      "SceneLoadingOverlay",
      "CrashModal",
      "boot.js",
    ],
    blurb:
      "The HUD owns the browser gates, both loading screens and the crash dialog; the engine\u{2019}s boot script watches for hangs and GPU loss and reports them. Loading has two surfaces: a progress bar while the engine boots, and the scene loader while a destination loads.",
    tracks: [
      {
        chain: "gates",
        items: [
          PLAY(),
          auto("mobile browser"),
          state("MOBILE GATE", {
            sub: "\u{201C}This experience isn\u{2019}t available on mobile browsers.\u{201D} \u{B7} App Store \u{B7} Google Play",
          }),
        ],
        branches: [
          {
            chain: "browser-gate",
            items: [
              auto("not Chrome on desktop"),
              state("BROWSER GATE", {
                sub: "\u{201C}Browser Not Supported\u{201D} \u{B7} Download Chrome",
              }),
            ],
          },
          {
            chain: "gpu-gate",
            items: [
              auto("no GPU acceleration"),
              state("GPU GATE", {
                sub: "\u{201C}Enable GPU acceleration\u{201D}",
              }),
              click("try anyway\u{2026}"),
              outcome("bypass cookie + reload", {
                sub: "30 days \u{B7} skips the GPU check only",
              }),
            ],
          },
          {
            chain: "untrusted",
            items: [
              auto("launch link not trusted"),
              state("UNTRUSTED LINK", {
                sub: "\u{201C}This Launch Link Is Not Trusted\u{201D}",
              }),
            ],
          },
        ],
      },
      {
        chain: "engine-boot",
        items: [
          auto("page loads"),
          state("BOOT PROGRESS", {
            busy: true,
            sub: "Downloading engine \u{B7} Compiling \u{B7} Initializing \u{B7} Starting workers \u{B7} Preparing graphics \u{B7} holds at 95% until the first avatar",
          }),
          auto("engine ready"),
          node("jump", "start screen", { href: "#entry" }),
        ],
      },
      {
        chain: "loading",
        items: [
          click("destination picked"),
          state("LOADING", {
            busy: true,
            sub: "\u{201C}LOADING N%\u{201D} \u{B7} \u{201C}TRAVELLING TO <realm>\u{201D} \u{B7} \u{201C}RECONNECTING\u{2026}\u{201D}",
          }),
          auto("scene shown, player ready, render settled, then 600 ms"),
          state("WORLD", { sub: "HUD chrome mounts" }),
        ],
        branches: [
          {
            chain: "tips",
            items: [
              state("TIPS", { sub: "a new tip every 10 s" }),
              {
                t: "edge",
                kind: "reversible",
                label: "\u{2039} \u{B7} \u{203A}",
              },
              outcome("manual browse"),
            ],
          },
        ],
      },
      {
        chain: "crash",
        items: [
          state("WORLD"),
          auto(
            "panic \u{B7} wgpu error flood \u{B7} GPU lost \u{B7} no frames ~16 s",
          ),
          node("modal", "CRASH", {
            sub: "\u{201C}The world crashed\u{201D} \u{B7} \u{201C}The 3D engine stopped unexpectedly.\u{201D}",
          }),
        ],
        branches: [
          { chain: "crash", items: [click("Reload"), outcome("page reload")] },
          {
            chain: "crash-dismiss",
            items: [
              click("Dismiss"),
              outcome("dialog closes", {
                sub: "watchdog re-armed \u{B7} the engine may still be down",
              }),
            ],
          },
          {
            chain: "launch-fail",
            items: [
              auto("engine fails to start"),
              node("modal", "CRASH", {
                sub: "\u{201C}Something went wrong\u{201D} \u{B7} \u{201C}The 3D engine couldn\u{2019}t start.\u{201D} \u{B7} Reload only",
              }),
            ],
          },
        ],
      },
      {
        chain: "react-fatal",
        items: [
          auto("HUD render error"),
          node("modal", "FATAL ERROR", {
            sub: "\u{201C}Something went wrong\u{201D} \u{B7} \u{201C}The app hit an unexpected error.\u{201D}",
          }),
          click("Reload"),
          outcome("page reload"),
        ],
        branches: [
          {
            chain: "surface-error",
            items: [
              auto("one panel fails"),
              outcome("that panel closes", {
                sub: "\u{201C}<Name> ran into a problem\u{201D} \u{B7} OK",
              }),
            ],
          },
        ],
      },
      {
        chain: "offline",
        items: [
          auto("connection lost"),
          node("modal", "CONNECTION LOST", {
            sub: "\u{201C}You appear to be offline.\u{201D} \u{B7} Exit Application \u{B7} Retry",
          }),
        ],
        branches: [
          {
            chain: "rooms",
            items: [
              auto("a room degrades"),
              outcome("Multiplayer status", {
                sub: "Realm room \u{B7} Scene room \u{B7} Private chat",
              }),
            ],
          },
          {
            chain: "banned",
            items: [
              auto("platform ban"),
              node("modal", "BANNED", {
                sub: "\u{201C}You\u{2019}re banned from Decentraland\u{201D} \u{B7} period + reason",
              }),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "hud",
    num: "03",
    title: "HUD Chrome, Menu & Chat",
    machines: [
      "Sidebar",
      "MainMenuShell",
      "Chat",
      "Minimap",
      "useEngineSession",
    ],
    blurb:
      "In-world chrome is DOM over the engine canvas: a left rail with popover panels, chat, toasts and an optional minimap. Full-screen pages share one menu shell; which one is open is session state, not a URL. Hint keys come from the engine\u{2019}s live key bindings, and Esc closes one layer at a time.",
    tracks: [
      {
        chain: "world",
        items: [
          state("WORLD", {
            sub: "rail + chat + toasts \u{B7} minimap if toggled on",
          }),
        ],
        branches: [
          {
            chain: "rail-top",
            chips: true,
            note: "rail top",
            items: [
              node("chip", "Me"),
              node("chip", "Map", { sub: "toggles the minimap" }),
              node("chip", "Discover", {
                sub: "Events [X] \u{B7} Places [Z] \u{B7} Communities [O]",
              }),
              node("chip", "Shop"),
              node("chip", "System", {
                sub: "Settings [P] \u{B7} FAQ \u{B7} Report Bug \u{B7} Support \u{B7} Discord",
              }),
              node("chip", "Notifications"),
            ],
          },
          {
            chain: "rail-bottom",
            chips: true,
            note: "rail bottom",
            items: [
              node("chip", "Scene permissions"),
              node("chip", "Portables", { sub: "only while one runs" }),
              node("chip", "Skybox"),
              node("chip", "Volume"),
              node("chip", "Emotes [B]"),
              node("chip", "Friends [L]"),
              node("chip", "Camera", {
                sub: "Take A Shot [C] \u{B7} Gallery [K]",
              }),
              node("chip", "Nearby Voice"),
              node("chip", "Chat"),
            ],
          },
          {
            chain: "always-on",
            chips: true,
            note: "on their own: toasts and connectivity notices \u{B7} Hide UI cycles: HUD hidden, then the scene UI too, then all back",
            items: [
              node("chip", "Toasts"),
              node("chip", "Connectivity"),
              node("chip", "Hide UI [U]"),
            ],
          },
        ],
      },
      {
        chain: "menu-loop",
        items: [
          state("WORLD"),
          click("page key / Discover \u{B7} System entry"),
          state("MENU", {
            sub: "tabs: Events [X] \u{B7} Places [Z] \u{B7} Shop \u{B7} Communities [O] \u{B7} Map [M] \u{B7} Backpack [I] \u{B7} Gallery [K] \u{B7} Settings [P] \u{B7} Lobby",
          }),
          click("Esc / \u{2715} / same key"),
          state("WORLD"),
        ],
        branches: [
          {
            chain: "lobby-door",
            items: [
              click("Lobby"),
              node("jump", "lobby", {
                href: "#entry",
                sub: "over the world \u{B7} picks travel from there",
              }),
            ],
          },
          {
            chain: "esc",
            items: [
              auto("Esc"),
              outcome("one layer closes", {
                sub: "last popup, else open panels, else the debug panel, else the lobby",
              }),
            ],
          },
        ],
      },
      {
        chain: "chat",
        items: [
          state("WORLD"),
          click("Enter / rail Chat"),
          state("CHAT", {
            sub: "Nearby \u{B7} DM tabs \u{B7} community chats \u{B7} @mentions \u{B7} :emoji:",
          }),
          click("send"),
          outcome("sendChat \u{2192} engine"),
        ],
        branches: [
          {
            chain: "chat-coords",
            items: [
              click("coordinates in a message"),
              node("modal", "TELEPORT PROMPT", {
                sub: "the place\u{2019}s picture, name and creator",
              }),
              click("Jump in"),
              node("jump", "travel", { href: "#go" }),
            ],
          },
          {
            chain: "chat-world",
            items: [
              click("world link"),
              node("modal", "CHANGE REALM?", {
                sub: "\u{201C}Are you sure you want to enter this World?\u{201D}",
              }),
              click("CONTINUE"),
              node("jump", "travel", { href: "#go", sub: "changeRealm" }),
            ],
          },
          {
            chain: "chat-url",
            items: [
              click("web link"),
              node("modal", "FOLLOW THIS LINK?", {
                sub: "\u{201C}Are you sure you want to follow this link?\u{201D}",
              }),
              click("Continue"),
              outcome("new tab"),
            ],
          },
          {
            chain: "chat-commands",
            chips: true,
            note: "slash commands; anything else goes to the engine console",
            items: [
              node("chip", "/goto"),
              node("chip", "/world"),
              node("chip", "/reload"),
              node("chip", "/help"),
              node("chip", "/debug"),
            ],
          },
        ],
      },
      {
        chain: "minimap",
        items: [
          state("MINIMAP", { sub: "scene name + parcel \u{B7} live position" }),
          click("Open map"),
          state("MAP PAGE"),
        ],
        branches: [
          {
            chain: "minimap-menu",
            chips: true,
            note: "minimap menu and header",
            items: [
              node("chip", "Set as Home"),
              node("chip", "Copy Link"),
              node("chip", "Reload Scene"),
              node("chip", "Minimap settings", {
                sub: "rotation \u{B7} atlas / satellite / camera",
              }),
              node("chip", "Favorite"),
              node("chip", "Tip this scene\u{2019}s creator"),
            ],
          },
        ],
      },
      {
        chain: "emote",
        items: [
          state("WORLD"),
          click("B / rail Emotes"),
          state("EMOTE WHEEL", {
            sub: "10 slots \u{B7} 0\u{2013}9 while it is open",
          }),
          click("slot"),
          outcome("triggerEmote", { sub: "wheel closes" }),
        ],
        branches: [
          {
            chain: "emote-customise",
            items: [
              click("Customise [E]"),
              node("jump", "backpack emotes", { href: "#avatar" }),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "avatar",
    num: "04",
    title: "Backpack, Profile & Identity",
    machines: [
      "BackpackPage",
      "MePanel",
      "Passport",
      "ProfileCard",
      "signOutOfWorld",
    ],
    blurb:
      "The Backpack edits a draft on the live preview and deploys the look once, when it closes, for guests and accounts alike. The rail\u{2019}s Me panel is the door to the profile and to sign-out, which leaves the world for the start screen.",
    tracks: [
      {
        chain: "backpack",
        items: [
          state("BACKPACK", {
            sub: "tabs: Wearables (Categories \u{B7} Saved Outfits) \u{B7} Emotes",
          }),
          click("category"),
          state("CATEGORY GRID", {
            sub: "owned items \u{B7} sort \u{B7} search \u{B7} SHOP",
          }),
          click("item"),
          outcome("worn on the preview", {
            sub: "a draft until the Backpack closes",
          }),
        ],
        branches: [
          {
            chain: "recolor",
            items: [
              click("color pickers"),
              outcome("recolor", { sub: "skin \u{B7} hair \u{B7} eyes" }),
            ],
          },
          {
            chain: "bp-emotes",
            items: [
              click("Emotes tab"),
              state("EMOTE SLOTS", { sub: "the 10 wheel slots" }),
            ],
          },
          {
            chain: "outfits",
            items: [
              click("Saved Outfits"),
              state("OUTFITS", {
                sub: "2 rows of 5 \u{B7} the second needs a NAME",
              }),
              click("SAVE OUTFIT"),
              outcome("slot saved"),
            ],
          },
          {
            chain: "randomize",
            items: [
              click("RANDOMIZE"),
              outcome("random look", { sub: "undo \u{B7} redo" }),
            ],
          },
          {
            chain: "bp-save",
            items: [
              auto("Backpack closes"),
              load("signed profile deploy (setAvatar)"),
              outcome("look saved"),
            ],
          },
          {
            chain: "bp-save-fail",
            items: [
              auto("deploy fails"),
              node("modal", "COULDN\u{2019}T SAVE YOUR LOOK", {
                sub: "Revert \u{B7} Retry",
              }),
            ],
          },
        ],
      },
      {
        chain: "me",
        items: [
          state("WORLD"),
          click("rail Me"),
          state("ME PANEL", {
            sub: "name \u{B7} copy wallet \u{B7} INVITE FRIENDS \u{B7} Backpack \u{B7} Profile \u{B7} Badges \u{B7} Sign Out \u{B7} Exit",
          }),
        ],
        branches: [
          {
            chain: "me-passport",
            items: [
              click("Profile / Badges"),
              state("PASSPORT", {
                sub: "OVERVIEW \u{B7} BADGES \u{B7} PHOTOS \u{B7} CREATIONS",
              }),
            ],
          },
          {
            chain: "signout",
            items: [
              click("Sign Out"),
              node("modal", "SIGN OUT?", {
                sub: "\u{201C}You leave the world and return to the start screen.\u{201D}",
              }),
              load("stored sign-ins cleared, page reloads"),
              node("jump", "start screen", { href: "#entry" }),
            ],
          },
          {
            chain: "me-exit",
            items: [
              click("Exit"),
              outcome("window closes, else the Sites home page"),
            ],
          },
        ],
      },
      {
        chain: "profile-card",
        items: [
          click("another avatar"),
          state("PROFILE CARD", {
            sub: "Add Friend \u{B7} Message \u{B7} Mention \u{B7} Gift \u{B7} Call \u{B7} View Passport \u{B7} Block \u{B7} Report",
          }),
        ],
        branches: [
          {
            chain: "card-gift",
            items: [
              click("Gift"),
              node("jump", "gifting", { href: "#social" }),
            ],
          },
          {
            chain: "card-report",
            items: [
              click("Report"),
              node("modal", "REPORT", {
                sub: "\u{201C}You will be redirected to a web form\u{201D}",
              }),
              route("/report/players", { plain: true, sub: "in a new tab" }),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "go",
    num: "05",
    title: "Explore & Travel",
    machines: ["EventsPage", "PlacesPage", "MapPage", "chatLinkPrompts"],
    blurb:
      "Events, Places, the Map and photos travel the same way, with no confirmation step: a parcel is a teleport, a world is a realm change. A realm change shows the scene loader until the destination is ready. Only links clicked in chat ask first.",
    tracks: [
      {
        chain: "events",
        items: [
          state("EVENTS", {
            sub: "day calendar \u{B7} Highlighted events \u{B7} day grid",
          }),
          click("JUMP IN \u{B7} parcel event"),
          load("teleport"),
          state("WORLD", { sub: "the page closes" }),
        ],
        branches: [
          {
            chain: "world-event",
            items: [
              click("JUMP IN \u{B7} world event"),
              load("changeRealm"),
              state("LOADING", {
                sub: "\u{201C}TRAVELLING TO <realm>\u{201D}",
              }),
            ],
          },
          {
            chain: "event-actions",
            chips: true,
            note: "event card actions",
            items: [
              node("chip", "REMIND ME"),
              node("chip", "Add to calendar"),
              node("chip", "Share"),
              node("chip", "CREATE EVENT"),
            ],
          },
        ],
      },
      {
        chain: "places",
        items: [
          state("PLACES", {
            sub: "Explore \u{B7} Recent \u{B7} Favorites \u{B7} My Places \u{B7} sort \u{B7} search \u{B7} categories",
          }),
          click("place card"),
          state("PLACE DETAIL", {
            sub: "like \u{B7} favorite \u{B7} home \u{B7} share",
          }),
          click("JUMP IN"),
          node("jump", "same chain", {
            href: "#go",
            sub: "parcel \u{2192} teleport \u{B7} world \u{2192} changeRealm",
          }),
        ],
        branches: [
          {
            chain: "world-password",
            items: [
              click("ENTER PASSWORD"),
              node("modal", "WORLD PASSWORD", {
                sub: "\u{201C}Enter the password to join this world\u{201D}",
              }),
              outcome("travel goes on"),
            ],
          },
        ],
      },
      {
        chain: "mapjump",
        items: [
          state("MAP", {
            sub: "Genesis City \u{B7} layers \u{B7} categories \u{B7} search \u{B7} satellite",
          }),
          click("place / event"),
          click("JUMP IN"),
          node("jump", "same chain", { href: "#go" }),
        ],
        branches: [
          {
            chain: "map-in-world",
            items: [
              auto("in a world"),
              outcome("warning", {
                sub: "\u{201C}This is the Genesis City map.\u{201D}",
              }),
            ],
          },
        ],
      },
      {
        chain: "photo-jump",
        items: [
          state("PHOTO DETAIL"),
          click("Jump In to <scene>"),
          node("jump", "same chain", { href: "#go" }),
        ],
      },
      {
        chain: "travel-refused",
        items: [
          auto("realm change refused"),
          node("modal", "CAN\u{2019}T TRAVEL THERE", {
            sub: "the player stays",
          }),
        ],
        branches: [
          {
            chain: "world-missing",
            items: [
              auto("world does not exist"),
              node("modal", "WORLD NOT FOUND"),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "scene",
    num: "06",
    title: "Scene Lifecycle",
    machines: [
      "initialize_scene.rs",
      "scene_runner/lib.rs",
      "scene_lod.rs",
      "imposters/render.rs",
      "ipfs/download.rs",
    ],
    blurb:
      "What the engine does under every teleport: the realm\u{2019}s scene list places every scene in one request, with parcel lookups as the fallback. Scenes spawn in waves of six, nearest and in view first, walk a four-step boot and run a tick loop with a 10 s watchdog. Until a scene shows, its near LOD, far LOD or an imposter tile stands in. None of the failure states below reach the web HUD.",
    tracks: [
      {
        chain: "scene-list",
        items: [
          auto("realm set"),
          state("SCENE LIST", {
            busy: true,
            sub: "GET /entities/active/scenes \u{B7} one request",
          }),
          auto("listed"),
          outcome("every scene placed", {
            sub: "unlisted parcels are empty, no lookups",
          }),
        ],
        branches: [
          {
            chain: "worlds-list",
            items: [
              auto("a world lists its scenes"),
              outcome("scene ids read directly"),
            ],
          },
          {
            chain: "pointers",
            items: [
              auto("no scene list"),
              state("PARCEL LOOKUP", {
                busy: true,
                sub: "POST /entities/active \u{B7} nearest first \u{B7} 100 per request, doubling to 1000",
              }),
              auto("resolved"),
              outcome("parcel \u{2192} scene | empty"),
            ],
          },
          {
            chain: "pointer-fail",
            items: [
              auto("lookup fails"),
              outcome("batch halves, retried next frame", {
                sub: "floor 100 \u{B7} the 10th failure logs a network error; nothing shows on screen",
              }),
            ],
          },
        ],
      },
      {
        chain: "boot-scene",
        items: [
          state("SPAWN WAVE", {
            sub: "6 slots \u{B7} nearest and in view first \u{B7} 20 s per slot",
          }),
          auto("in load range (10 m default) or the live ring"),
          state("SPAWNED", { sub: "\u{201C}spawning scene\u{201D}" }),
          auto("entity fetched"),
          state("SCENE ENTITY", {
            sub: "scene.json + content map \u{B7} Bevy variants manifest",
          }),
          auto("main.crdt, if any"),
          state("MAIN CRDT"),
          auto("js module ready"),
          state("JAVASCRIPT", {
            sub: "\u{201C}started scene\u{201D} \u{B7} one sandbox worker per scene \u{B7} SDK6 through the adaption layer",
          }),
          auto("tick 5"),
          outcome("scene raised", {
            sub: "parked at y \u{2212}1000 until then \u{B7} its stand-in stays until its models load",
          }),
        ],
        branches: [
          {
            chain: "boot-fail",
            items: [
              auto("any step fails"),
              state("FAILED", {
                sub: "terminal \u{B7} no retry until despawn + respawn",
              }),
            ],
          },
          {
            chain: "defer",
            items: [
              auto("your own scene still loading"),
              outcome("the rest waits", {
                sub: "only your scene, system scenes and portables spawn \u{B7} no time cap",
              }),
            ],
          },
          {
            chain: "asset-fetch",
            note: "per-asset fetches: 30 s header / 10 s stall timeouts, up to 4 attempts, failed URLs muted 10 s (a definitive 4xx on a content hash for the session); misses show as missing meshes",
            items: [],
          },
        ],
      },
      {
        chain: "tick",
        items: [
          state("RUNNING", { sub: "CRDT tick loop \u{21C4} renderer" }),
          auto("no reply for 10 s"),
          state("BROKEN", {
            sub: "\u{201C}has not responded for 10s, marking broken\u{201D} \u{B7} worker stopped",
          }),
        ],
        branches: [
          {
            chain: "js-error",
            items: [
              auto("js exception"),
              state("BROKEN", { sub: "error in the scene console" }),
            ],
          },
          {
            chain: "broken-surface",
            items: [
              auto("what you see on web"),
              outcome("the scene freezes", {
                sub: "the engine\u{2019}s \u{201C}not responding\u{2026} timeout in N seconds\u{201D} title is not rendered by the web loader",
              }),
            ],
          },
        ],
      },
      {
        chain: "arrive-wait",
        items: [
          auto("teleport / realm change"),
          state("OUT OF WORLD", {
            sub: "player held while the destination boots",
          }),
          auto(
            "scene ready \u{B7} broken \u{B7} failed \u{B7} empty \u{B7} refused",
          ),
          outcome("dropped into the world"),
        ],
      },
      {
        chain: "unload",
        items: [
          auto(
            "beyond load + unload distance (10 + 10 m default) and the keep ring",
          ),
          outcome("despawned"),
        ],
        branches: [
          {
            chain: "realm-purge",
            items: [
              auto("realm change"),
              outcome("full purge", {
                sub: "all non-portable scenes, parcel lookups and imposters",
              }),
            ],
          },
        ],
      },
      {
        chain: "stand-in",
        items: [
          auto("scene not shown yet"),
          state("STAND-IN", { sub: "nearest that exists wins" }),
        ],
        branches: [
          {
            chain: "near-lod",
            items: [
              auto("within the near ring (3)"),
              outcome("near LOD", {
                sub: "the scene\u{2019}s own models \u{B7} colliders block walking in",
              }),
            ],
          },
          {
            chain: "far-lod",
            items: [
              auto("within the far ring (20)"),
              outcome("far LOD", {
                sub: "one baked mesh \u{B7} 5 failures, then a 60 s cool-down",
              }),
            ],
          },
        ],
      },
      {
        chain: "imposter",
        items: [
          auto("beyond the LOD rings"),
          state("IMPOSTER", {
            sub: "baked tiles \u{B7} rings at 100 \u{B7} 200 \u{B7} 400 \u{B7} 800 \u{B7} 1600 m",
          }),
        ],
        branches: [
          {
            chain: "imposter-load",
            items: [
              auto("tile requested"),
              state("PENDING", {
                busy: true,
                sub: "up to 6 downloads on web \u{B7} a coarser parent stands in \u{B7} paused while your scene loads",
              }),
              auto("zip fetched"),
              outcome("rendered"),
            ],
          },
          {
            chain: "imposter-miss",
            items: [
              auto("no bake exists"),
              outcome("nothing, sky and fog", {
                sub: "remembered as missing until the realm changes",
              }),
            ],
          },
          {
            chain: "imposter-live",
            items: [
              auto("a live scene or LOD shows"),
              outcome("imposter suppressed"),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "social",
    num: "07",
    title: "Social & Comms",
    machines: [
      "FriendsPanel",
      "CommunitiesPage",
      "NearbyVoiceWidget",
      "NotificationsPanel",
      "GiftPicker",
    ],
    blurb:
      "Friends, communities, voice and notifications run through the engine\u{2019}s social client; the page signs nothing. Friends is one floating panel, Communities a menu page, voice a rail popover.",
    tracks: [
      {
        chain: "friends",
        items: [
          state("FRIENDS", {
            sub: "rail or [L] \u{B7} Friends \u{B7} Requests \u{B7} Blocked",
          }),
          click("accept / reject / cancel / delete / block / unblock"),
          outcome("friendAction \u{2192} engine social client"),
        ],
        branches: [
          {
            chain: "friend-row",
            items: [
              click("Jump to Location / Chat"),
              outcome("travel \u{B7} a DM tab"),
            ],
          },
          {
            chain: "friend-request",
            items: [
              click("Add Friend on a profile card"),
              node("modal", "FRIEND REQUEST", { sub: "with an intro message" }),
              outcome("\u{201C}Friend Request Sent To <name>\u{201D}"),
            ],
          },
        ],
      },
      {
        chain: "communities",
        items: [
          state("COMMUNITIES", {
            sub: "My Communities \u{B7} browse \u{B7} search \u{B7} Invites & Requests \u{B7} + CREATE A COMMUNITY",
          }),
          click("Join / Request to Join"),
          outcome("membership updated"),
        ],
        branches: [
          {
            chain: "community-detail",
            items: [
              click("community card"),
              state("COMMUNITY", {
                sub: "ANNOUNCEMENTS \u{B7} MEMBERS \u{B7} PLACES \u{B7} PHOTOS \u{B7} events",
              }),
            ],
          },
          {
            chain: "community-leave",
            items: [
              click("\u{22EE} Leave community"),
              outcome("membership removed"),
            ],
          },
          {
            chain: "community-stream",
            items: [
              click("Join stream / Start stream"),
              state("VOICE CHAT", { sub: "speakers \u{B7} people" }),
            ],
          },
        ],
      },
      {
        chain: "voice",
        items: [
          state("NEARBY VOICE", {
            sub: "Hear others \u{B7} voice volume \u{B7} talk key T",
          }),
          { t: "edge", kind: "reversible", label: "mic on / off" },
          outcome("setMic \u{2192} engine"),
        ],
      },
      {
        chain: "notifications",
        items: [
          state("WORLD"),
          click("bell"),
          state("NOTIFICATIONS", {
            sub: "unread badge \u{B7} Mark all read \u{B7} in place of the minimap",
          }),
        ],
        branches: [
          {
            chain: "notification-toast",
            items: [auto("new notification"), outcome("toast")],
          },
          {
            chain: "reward",
            items: [
              auto("reward on its way"),
              node("modal", "REWARD", { sub: "item on its rarity tile" }),
              click("COLLECT"),
              outcome("closed"),
            ],
          },
        ],
      },
      {
        chain: "gifting",
        items: [
          state("PROFILE CARD"),
          click("Gift"),
          state("GIFT PICKER", {
            sub: "\u{201C}Send a Gift to <name>\u{201D} \u{B7} wearables \u{B7} emotes",
          }),
          load("item transfer", { label: "SEND GIFT" }),
          outcome("\u{201C}Gift Sent to <name>!\u{201D}"),
        ],
        branches: [
          {
            chain: "gift-received",
            items: [
              auto("gift received"),
              outcome("gift toast", { sub: "top centre \u{B7} 5 s" }),
              click("toast or its notification"),
              node("modal", "GIFT RECEIVED"),
              click("GO TO BACKPACK"),
              node("jump", "backpack", { href: "#avatar" }),
            ],
          },
        ],
      },
    ],
  },

  {
    id: "shop",
    num: "08",
    title: "Shop, Credits & Tips",
    machines: ["InWorldShop", "CreditsTopUpPanel", "DonatePanel"],
    blurb:
      "On /play the Shop runs in-world: the engine\u{2019}s avatar preview wears what you select, and Credits purchases go through the web shell, which holds the wallet. Resales, anything not sold in Credits, and hosts without the in-world Shop open the web Shop instead.",
    tracks: [
      {
        chain: "shop",
        items: [
          state("WORLD"),
          click("rail Shop"),
          state("SHOP PAGE", {
            sub: "avatar preview \u{B7} catalogue \u{B7} cart",
          }),
          load("purchase dialog in the web shell", { label: "BUY" }),
          outcome("bought with Credits"),
        ],
        branches: [
          {
            chain: "shop-web",
            items: [
              auto("resale \u{B7} not in Credits \u{B7} no in-world Shop"),
              route("/shop", {
                plain: true,
                sub: "the web Shop, in a new tab",
              }),
            ],
          },
        ],
      },
      {
        chain: "credits",
        items: [
          click("BUY CREDITS"),
          state("TOP UP", { sub: "pack picker" }),
          load("payment page in another tab"),
          outcome("granted \u{B7} failed"),
        ],
      },
      {
        chain: "scene-purchase",
        items: [
          auto("a scene offers an item"),
          node("modal", "PURCHASE", { sub: "confirm one item" }),
          outcome("the outcome goes back to the scene", {
            sub: "\u{201C}unavailable\u{201D} where the host cannot buy",
          }),
        ],
      },
      {
        chain: "tip",
        items: [
          state("MINIMAP"),
          click("Tip this scene\u{2019}s creator"),
          state("TIP", { sub: "MANA or USD" }),
          load("signed by the host", { label: "SEND TIP" }),
          outcome("tip sent", { sub: "a tip emote plays" }),
        ],
      },
    ],
  },

  {
    id: "system",
    num: "09",
    title: "Camera, Settings & Permissions",
    machines: [
      "PhotoModeOverlay",
      "SettingsPanel",
      "SkyboxTime",
      "PermissionDialog",
      "DebugPanel",
    ],
    blurb:
      "Photo mode hands the camera to the engine and the HUD draws the frame; settings come from the engine\u{2019}s own categories and are written back to it; scenes ask for capabilities through one queued prompt.",
    tracks: [
      {
        chain: "camera",
        items: [
          state("WORLD"),
          click("C / Camera \u{2192} Take A Shot"),
          state("PHOTO MODE", {
            sub: "engine camera \u{B7} frame and grid overlay",
          }),
          click("Space / Shoot"),
          load("takePhoto, the engine renders"),
          outcome("saved to the reel"),
        ],
      },
      {
        chain: "gallery",
        items: [
          state("GALLERY", { sub: "\u{201C}Storage N/M photos taken\u{201D}" }),
          click("photo"),
          state("PHOTO DETAIL", {
            sub: "date \u{B7} owner \u{B7} place \u{B7} people \u{B7} public \u{B7} share \u{B7} download \u{B7} delete",
          }),
        ],
      },
      {
        chain: "settings",
        items: [
          state("SETTINGS", {
            sub: "Graphics \u{B7} Sounds \u{B7} Controls \u{B7} Chat \u{B7} engine categories",
          }),
          click("toggle / slider"),
          outcome("setSetting \u{2192} engine", {
            sub: "Target Frame Rate \u{B7} Anti-aliasing \u{B7} Shadows \u{B7} Fog \u{B7} Live Scene Ring \u{B7} volumes \u{B7} \u{201C}Receive direct messages from\u{201D}",
          }),
        ],
      },
      {
        chain: "skybox",
        items: [
          state("MINIMAP NIGHT/DAY", {
            sub: "time \u{B7} Auto \u{B7} slider 0\u{2013}24 h",
          }),
          click("slider"),
          outcome("/time command \u{2192} engine"),
        ],
        branches: [
          {
            chain: "skybox-scene",
            items: [
              auto("the scene sets the time"),
              outcome("controls off", { sub: "overriding it is a setting" }),
            ],
          },
        ],
      },
      {
        chain: "permission",
        items: [
          auto("scene asks for a capability"),
          node("modal", "PERMISSION", {
            sub: "\u{201C}The scene <name> wants permission to <action>\u{201D}",
          }),
          click("Allow / Deny"),
          outcome("permissionResolve \u{2192} engine", {
            sub: "This visit \u{B7} Always for Scene \u{B7} Realm \u{B7} Global",
          }),
        ],
        branches: [
          {
            chain: "permission-esc",
            items: [auto("Esc or a click outside"), outcome("denied once")],
          },
          {
            chain: "permission-list",
            items: [
              click("rail Scene permissions"),
              state("PERMISSIONS", {
                sub: "in force now \u{B7} stored rules \u{B7} reset",
              }),
            ],
          },
        ],
      },
      {
        chain: "debug",
        items: [
          click("rail \u{2026} \u{2192} Debug panel \u{B7} /debug"),
          state("DEBUG PANEL", {
            sub: "engine sections: connectivity \u{B7} transports \u{B7} voice \u{B7} LOD \u{B7} requests",
          }),
        ],
      },
    ],
  },

  {
    id: "meta",
    num: "10",
    title: "Exits & Meta",
    machines: ["exitApplication"],
    blurb:
      "Once in-world, the engine writes ?position and ?realm into the address, so a reload is a link launch back to the same place. The menu\u{2019}s Lobby button is the way back to the lobby; Sign Out and Exit leave. And the map maps itself.",
    tracks: [
      {
        chain: "exit",
        items: [
          state("WORLD"),
          click("browser reload"),
          outcome("the same place", {
            sub: "stored sign-in with more than 24 h left: no lobby",
          }),
        ],
        branches: [
          {
            chain: "exit-expired",
            items: [
              auto("24 h or less left"),
              outcome("start screen, then the same place"),
            ],
          },
        ],
      },
      {
        chain: "exit-app",
        items: [
          click("Exit (Me panel \u{B7} lobby menu \u{B7} start screen footer)"),
          outcome("window closes, else the Sites home page"),
        ],
      },
      {
        chain: "map-meta",
        items: [
          route("/explorer-map", { sub: "this page" }),
          sep(),
          PLAY({ sub: "the product" }),
        ],
      },
    ],
  },
];

export const STATS = /* @__PURE__ */ computeStats(SECTIONS);

export const ASCII_SOURCE = `# Explorer (/play): click/state sitemap

Every edge is one user CLICK, or a LOAD\u{23F3} when the transition invokes work >100ms
(engine boot, deploys, travel). States in CAPS are screens or engine states;
\`/paths\` are URLs. Surveyed against library/ui/apps/hud, library/explorer-core,
apps/bevy-explorer/src/play and the engine crates in rendering/bevy-explorer/source.

\`\`\`
/play  (Sites shell \u{B7} HUD + engine in /play/app.html \u{B7} the engine holds the world)
\u{251C}\u{2500}\u{2500} gates: mobile \u{25B6} MOBILE GATE \u{B7} not Chrome \u{25B6} BROWSER GATE \u{B7} no GPU \u{25B6} GPU GATE
\u{2502}          \u{2500}[try anyway\u{2026}]\u{25B6} 30-day cookie + reload \u{B7} untrusted link \u{25B6} UNTRUSTED LINK
\u{251C}\u{2500}\u{2500} BOOT PROGRESS  Downloading engine \u{25B6} Compiling \u{25B6} \u{2026} \u{25B6} holds at 95% until an avatar
\u{251C}\u{2500}\u{2500} SPLASH \u{25B6} START "Welcome to Decentraland!" \u{2500}[Play as guest]\u{23F3}\u{25B6} signed in
\u{2502}    \u{251C}\u{2500}[Login or signup]\u{25B6} LOG IN "Log in or Sign up"
\u{2502}    \u{2502}    \u{251C}\u{2500} e-mail \u{2500}[NEXT]\u{25B6} CODE "Enter verification code" \u{23F3} \u{25B6} signed in
\u{2502}    \u{2502}    \u{2514}\u{2500} Google/MetaMask/Discord/Apple/X/Coinbase/WalletConnect \u{23F3} /auth/login
\u{2502}    \u{2502}       \u{25B6} back with ?signedIn=1
\u{2502}    \u{251C}\u{2500} stored sign-in >24h left \u{25B6} VERIFYING "Verifying your account..." (15s)
\u{2502}    \u{251C}\u{2500} new account / terms \u{25B6} LOOK "Choose a Starting Look" \u{2500}[CONTINUE]\u{25B6} NAME
\u{2502}    \u{2502}    \u{2500}[Jump in]\u{23F3} profile deploy
\u{2502}    \u{2514}\u{2500} ?position / ?realm / ?world \u{25B6} straight to LOADING (no lobby)
\u{251C}\u{2500}\u{2500} LOBBY  engine stage + widgets: Jump In Home \u{B7} Live/Upcoming Events \u{B7} Friends \u{B7}
\u{2502}    Jump Back In \u{B7} Recommended Places \u{B7} My Communities \u{B7} Gallery \u{B7} Go to
\u{2502}    \u{2500}[JUMP IN / card / Go to]\u{25B6} LOADING \u{B7} \u{2500}[Sign Out]\u{25B6} "Sign out?" \u{25B6} START
\u{251C}\u{2500}\u{2500} LOADING  "LOADING N%" \u{B7} "TRAVELLING TO <realm>" \u{B7} tips \u{2039}\u{21C4}\u{203A} (10s) \u{25B6} WORLD
\u{251C}\u{2500}\u{2500} crash: panic / wgpu flood / GPU lost / no frames ~16s \u{25B6} CRASH "The world
\u{2502}    crashed" \u{2500}[Reload] \u{B7} \u{2500}[Dismiss] \u{B7} launch failure \u{25B6} "Something went wrong"
\u{2502}    HUD render error \u{25B6} FATAL ERROR \u{2500}[Reload] \u{B7} offline \u{25B6} CONNECTION LOST
\u{2502}
\u{251C}\u{2500}\u{2500} WORLD  rail + chat + toasts (+ minimap)
\u{2502}    \u{251C}\u{2500} rail top: Me \u{B7} Map \u{B7} Discover \u{B7} Shop \u{B7} System \u{B7} Notifications
\u{2502}    \u{251C}\u{2500} rail bottom: permissions \u{B7} portables \u{B7} Skybox \u{B7} Volume \u{B7} Emotes[B] \u{B7}
\u{2502}    \u{2502}  Friends[L] \u{B7} Camera \u{B7} Nearby Voice \u{B7} Chat
\u{2502}    \u{251C}\u{2500} MENU tabs: Events[X] Places[Z] Shop Communities[O] Map[M] Backpack[I]
\u{2502}    \u{2502}  Gallery[K] Settings[P] \u{B7} Lobby \u{B7} Esc/\u{2715}/same key \u{25B6} WORLD
\u{2502}    \u{251C}\u{2500} CHAT: Nearby \u{B7} DMs \u{B7} communities \u{2500}[send]\u{25B6} sendChat \u{B7} links confirm first
\u{2502}    \u{251C}\u{2500} MINIMAP \u{2500}[Open map]\u{25B6} MAP \u{B7} Set as Home \u{B7} Copy Link \u{B7} Reload Scene
\u{2502}    \u{2514}\u{2500} EMOTE WHEEL [B]: 10 slots \u{2500}[slot]\u{25B6} triggerEmote
\u{2502}
\u{251C}\u{2500}\u{2500} BACKPACK  Wearables (Categories \u{B7} Saved Outfits) \u{B7} Emotes \u{B7} draft on preview
\u{2502}    Backpack closes \u{23F3} signed profile deploy
\u{251C}\u{2500}\u{2500} ME PANEL \u{2500}[Profile]\u{25B6} PASSPORT \u{B7} \u{2500}[Sign Out]\u{25B6} "Sign out?" \u{23F3} reload \u{25B6} START
\u{2502}    another avatar \u{25B6} PROFILE CARD: Add Friend \u{B7} Gift \u{B7} Block \u{B7} Report
\u{2502}
\u{251C}\u{2500}\u{2500} TRAVEL (Events \u{B7} Places \u{B7} Map \u{B7} photos): parcel \u{23F3} teleport \u{B7}
\u{2502}    world \u{23F3} changeRealm \u{25B6} LOADING "TRAVELLING TO <realm>" \u{B7} no confirm step
\u{2502}    chat world link \u{25B6} CHANGE REALM? \u{2500}[CONTINUE] \u{B7} refused \u{25B6} "Can't travel there"
\u{2502}
\u{251C}\u{2500}\u{2500} SCENE LIFECYCLE (engine)
\u{2502}    GET /entities/active/scenes places every scene \u{B7} fallback POST
\u{2502}    /entities/active nearest first, 100 \u{D7}2 \u{2192} 1000, halves on failure
\u{2502}    waves of 6: SPAWNED \u{25B6} SCENE ENTITY \u{25B6} MAIN CRDT \u{25B6} JAVASCRIPT \u{2500}tick 5\u{2500}\u{25B6} raised
\u{2502}    any step fails \u{25B6} FAILED \u{B7} RUNNING \u{21C4} CRDT \u{B7} no reply 10s \u{25B6} BROKEN (frozen,
\u{2502}    no banner on web) \u{B7} OUT OF WORLD until ready/broken/failed/empty/refused
\u{2502}    stand-ins: near LOD \u{B7} far LOD \u{B7} imposter tiles 100/200/400/800/1600m
\u{2502}
\u{251C}\u{2500}\u{2500} SOCIAL: FRIENDS [L] friendAction \u{B7} COMMUNITIES \u{B7} NEARBY VOICE setMic \u{B7}
\u{2502}    NOTIFICATIONS \u{B7} GIFT PICKER \u{23F3} "Gift Sent to <name>!"
\u{251C}\u{2500}\u{2500} SHOP: rail Shop \u{25B6} SHOP PAGE \u{2500}[BUY]\u{23F3} Credits via the web shell \u{B7} BUY CREDITS
\u{2502}    \u{23F3} payment tab \u{B7} TIP \u{23F3} signed by the host
\u{251C}\u{2500}\u{2500} SYSTEM: PHOTO MODE [C] \u{2500}[Space]\u{23F3} takePhoto \u{B7} GALLERY \u{B7} SETTINGS setSetting \u{B7}
\u{2502}    SKYBOX /time \u{B7} PERMISSION [Allow/Deny] permissionResolve \u{B7} DEBUG PANEL
\u{2502}
\u{2514}\u{2500}\u{2500} exits: reload \u{25B6} same place (URL carries ?position/?realm) \u{B7} Lobby button \u{B7}
     Sign Out \u{25B6} START \u{B7} Exit \u{B7} /explorer-map (this map)
\`\`\`

Legend: \`[x]\` = click edge \u{B7} \`\u{23F3}\` = >100ms invoked load \u{B7} \`\u{21C4}\` = reversible
pair. /explorer/map 308s here.
`;
