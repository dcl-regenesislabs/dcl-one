import type { MouseEvent } from "react";

import { ButtonDownload, Tooltip } from "@dcl/one-ui";

import type { DownloadOption } from "@/data/lib/download/creator-hub.server";

import OtherBuilds, { downloadFor } from "./OtherBuilds";

const copy = { download: "Download Creator Hub" };

type Props = {
  primary: DownloadOption;
  others: DownloadOption[];
  onDownload: (option: DownloadOption, kind: "primary" | "secondary", event: MouseEvent<HTMLAnchorElement>) => void;
  className?: string;
};

/** The Creator Hub installer button for this system, named by a tooltip, and the other builds under it. */
export default function CreatorHubDownload({ primary, others, onDownload, className }: Props) {
  return (
    <>
      <Tooltip label={downloadFor(primary)} side="top" className={className}>
        <ButtonDownload
          href={primary.url}
          data-os={primary.osKey}
          data-arch={primary.arch}
          label={copy.download}
          platform={primary.osKey === "macos" ? "apple" : "windows"}
          platformLabel={primary.os}
          onClick={(event) => onDownload(primary, "primary", event)}
        />
      </Tooltip>
      <OtherBuilds
        options={others}
        className={className}
        onDownload={(option, event) => onDownload(option, "secondary", event)}
      />
    </>
  );
}
