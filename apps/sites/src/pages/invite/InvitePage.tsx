import { lazy, Suspense, useEffect, useState } from "react";
import { InviteLanding } from "@dcl/one-ui";
import { docsUrl } from "@web-core/docs";

import SitesLayout from "@/features/components/chrome/SitesLayout";
import { storeReferrer } from "@/core/lib/referrer";
import { detectPlatform } from "@/features/download/options";

import { referralUrl } from "./referral-url";

// @dcl/one-ui has no avatar renderer for the web: the page draws the inviter's avatar into the landing's slot.
const WearablePreview = lazy(() => import("@/features/wearable-preview/WearablePreview"));

type InvitePageProps = {
  referrerName: string | null;
  referrerAddress: string | null;
  directDownload?: boolean;
};

/** The invite landing without the site navigation, as decentraland.org shows it. */
export function InvitePage({
  referrerName,
  referrerAddress,
  directDownload = false,
}: InvitePageProps) {
  // The renderer and mobile UA check run in the browser only: the server stays cacheable without Vary: User-Agent.
  const [client, setClient] = useState(false);
  const [mobile, setMobile] = useState(false);
  useEffect(() => {
    setClient(true);
    setMobile(detectPlatform(navigator.userAgent).kind === "mobile");
  }, []);
  const address = referrerAddress?.toLowerCase() ?? "";
  useEffect(() => {
    if (address) storeReferrer(address, { replace: true });
  }, [address]);
  return (
    <SitesLayout hideNav>
      <InviteLanding
        referrerName={referrerName}
        joinHref={referralUrl(address, { directDownload: directDownload && !mobile })}
        faqsHref={docsUrl("player/faqs")}
        avatar={
          client && address ? (
            <Suspense fallback={null}>
              <WearablePreview profile={address} controls={false} />
            </Suspense>
          ) : null
        }
      />
    </SitesLayout>
  );
}
