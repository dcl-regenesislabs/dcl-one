import { useEffect, useRef, useState } from "react";

import { creatorHubBannerUrl as banner } from "@dcl/one-ui";
import logo from "./creator-hub-download-logo.svg?url";
import SitesLayout from "../components/chrome/SitesLayout";

import type { DownloadOption, OsKey } from "@/data/lib/download/creator-hub.server";
import { detectMacChip, isTouchMac, preferChip } from "@/data/lib/download/mac-chip";
import { track } from "@/core/lib/telemetry/track";

import { SubNav } from "../creators/components/SubNav";
import { useHelpChat } from "../creators/hooks/useHelpChat";
import { CREATOR_HUB_DOWNLOAD_STORY, useCreatorHubDownloadClick } from "./creator-hub-click";
import CreatorHubDownload from "./CreatorHubDownload";
import CreatorHubElsewhere from "./CreatorHubElsewhere";
import styles from "./CreatorHubDownloadPage.module.css";

const copy = { title: "Decentraland Creator Hub" };

type Props = {
  sid: string;
  /** The verified wallet, sent as the download Click's `userId`. */
  userId?: string | null;
  version: string;
  /** The link named a system or a chip. */
  overridden: boolean;
  /** A Mac named only by its User-Agent: the browser picks the build for its chip. */
  macChipUnknown: boolean;
  detectedOs: OsKey;
  detectedArch: string;
  /** None on phones, tablets and Linux, which then get the docs and a link to send to a computer. */
  primary: DownloadOption | null;
  secondary: DownloadOption[];
};

/** The Creator Hub download page: the installer for this system and the other builds under it. */
export default function CreatorHubDownloadPage({
  sid,
  userId,
  version,
  overridden,
  macChipUnknown,
  detectedOs,
  detectedArch,
  primary,
  secondary,
}: Props) {
  const [offered, setOffered] = useState({ primary, others: secondary });
  const onDownload = useCreatorHubDownloadClick({ sid, userId }, "download-page");
  const viewed = useRef<string | null>(null);
  useHelpChat();

  useEffect(() => {
    const next =
      primary?.osKey !== "macos" || !macChipUnknown
        ? { primary, others: secondary }
        : isTouchMac()
          ? { primary: null, others: [] }
          : preferChip(detectMacChip(), primary, secondary);
    setOffered(next);
    const os = next.primary?.osKey ?? detectedOs;
    const arch = next.primary?.arch ?? detectedArch;
    const key = `${os}|${arch}`;
    if (viewed.current === key) return;
    viewed.current = key;
    track("lp_creatorhub_download_viewed", { os, arch, version, overridden }, { sid, story: CREATOR_HUB_DOWNLOAD_STORY });
  }, [primary, secondary, macChipUnknown, detectedOs, detectedArch, version, overridden, sid]);

  const main = offered.primary;
  return (
    <SitesLayout active="create">
      <SubNav />
      <main className={styles.root} data-os={main?.osKey} data-arch={main?.arch} data-version={version}>
        <div className={styles.card}>
          <div className={styles.info}>
            <img className={styles.logo} src={logo} alt="Decentraland" width="20" height="20" />
            <h1 className={styles.title}>{copy.title}</h1>

            {main ? (
              <div className={styles.actions}>
                <CreatorHubDownload primary={main} others={offered.others} onDownload={onDownload} />
              </div>
            ) : (
              <CreatorHubElsewhere sid={sid} />
            )}
          </div>

          <img
            className={styles.banner}
            src={banner}
            width={752}
            height={500}
            alt="Decentraland Creator Hub"
          />
        </div>
        {main && (
          <noscript>
            <a href={main.url}>Download Decentraland Creator Hub for {main.os}</a>
          </noscript>
        )}
      </main>
    </SitesLayout>
  );
}
