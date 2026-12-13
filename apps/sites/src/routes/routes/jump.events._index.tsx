import { JumpCard, JumpEventActions, JumpPage } from "@dcl/one-ui";
import { useEffect, useState } from "react";
import { redirect } from "react-router";
import SitesLayout from "@/features/components/chrome/SitesLayout";

import { useAuth } from "@/data/lib/auth/context";
import { siteUrl } from "@/data/lib/catalyst/bases";
import { eventShareUrl, googleCalendarUrl, readJumpTarget, toEventCard } from "@/data/lib/catalyst/jump/jump";
import { loadCreator, loadJumpEvent, loadJumpPlace } from "@/data/lib/catalyst/jump/jump.server";
import { openSignIn } from "@/features/components/auth/signin-store";
import { useLocalWhen } from "@/features/jump/useLocalWhen";
import { useRemindMe } from "@/features/jump/useRemindMe";
import { detectPlatform } from "@/features/download/options";
import { jumpInFor, mobileLaunch } from "@/features/jump/mobileLaunch";
import { cardProps, eventActionState } from "@/features/jump/view";

import { EVENTS_SECTION, destinationMeta, eventCard, jumpCanonicalPath, jumpPosition, sectionCard } from "../lib/destination-meta";
import { absoluteUrl, publicBase } from "../lib/social-meta";
import type { Route } from "./+types/jump.events._index";
import { parseReferrer, storeReferrer } from "@/core/lib/referrer";

/** The card of the event the link opens; an unknown one redirects to the invalid page before this renders. */
export function meta({ loaderData, location, matches }: Route.MetaArgs) {
  const params = new URLSearchParams(location.search);
  const target = readJumpTarget(params);
  // A default spawn point can load an event even when the shared link names none.
  const selected = (target.id && target.validId) || target.realm || jumpPosition(params);
  const url = absoluteUrl(publicBase(matches), jumpCanonicalPath(location.pathname, params, "event"));
  return destinationMeta(loaderData && selected ? eventCard(loaderData.shareEvent) : sectionCard(EVENTS_SECTION), { url });
}

const INVALID = "/jump/events/invalid";
const EVENTS_HREF = "/events";

/** An unknown id, a malformed position or no event at the target lands on the invalid page; a failed read is a 503. */
export async function loader({ request }: Route.LoaderArgs) {
  const target = readJumpTarget(new URL(request.url).searchParams);
  if (!target.validRealm || !target.validId || (!target.id && !target.validPosition)) throw redirect(INVALID);
  const opts = { signal: request.signal };
  const event = await loadJumpEvent(target, opts).catch((error: unknown) => {
    // A visitor who navigated away aborted the read: that is not an outage.
    if (request.signal.aborted) throw error;
    throw new Response("Events are temporarily unavailable", { status: 503 });
  });
  if (!event) throw redirect(INVALID);
  let card = toEventCard(event);
  const [creator, place] = await Promise.all([
    event.user ? loadCreator(event.user, opts).catch(() => null) : null,
    // A live event's occupancy is its scene's; the event record carries none.
    card.event?.live
      ? loadJumpPlace({ lookup: card.coordinates, realm: card.realm }, opts).catch(() => null)
      : null,
  ]);
  if (place?.user_count) card = { ...card, userCount: place.user_count };
  // The public site origin when configured, else the origin this request reached.
  const configured = siteUrl("/");
  const shareUrl = eventShareUrl(/^https?:\/\//.test(configured) ? configured : new URL(request.url).origin, event.id, card);
  return {
    eventId: event.id,
    shareEvent: { name: event.name, scene_name: event.scene_name ?? null, description: event.description, image: event.image },
    card: cardProps(card, creator),
    state: eventActionState(card),
    shareUrl,
    calendarHref: card.event
      ? googleCalendarUrl(
          { title: card.title, description: card.description, startAt: card.event.startAt, finishAt: card.event.finishAt },
          shareUrl,
        )
      : null,
    shareText: { title: card.title, text: card.description },
    launch: mobileLaunch(detectPlatform(request.headers.get("user-agent")), {
      ...card,
      referrer: parseReferrer(new URL(request.url).searchParams.get("referrer")),
    }),
    referrer: parseReferrer(new URL(request.url).searchParams.get("referrer")),
  };
}

/** The launch target depends on the visitor's device. */
export function headers() {
  return { Vary: "User-Agent" };
}

export default function JumpEvents({ loaderData }: Route.ComponentProps) {
  const { eventId, card, state, shareUrl, calendarHref, shareText, launch, referrer } = loaderData;
  useEffect(() => {
    if (referrer) storeReferrer(referrer);
  }, [referrer]);
  const { identity } = useAuth();
  const remind = useRemindMe(identity, eventId, () => openSignIn(), state === "upcoming");
  const [shareNotice, setShareNotice] = useState<string>();

  const shareOnX = `https://x.com/intent/post?text=${encodeURIComponent(shareText.title)}&url=${encodeURIComponent(shareUrl)}`;
  async function copyLink() {
    try {
      await navigator.clipboard.writeText(shareUrl);
      setShareNotice("Link copied to clipboard.");
    } catch {
      setShareNotice(`Copy this link to share: ${shareUrl}`);
    }
  }

  const when = useLocalWhen(card.when);

  const actions =
    state === "live" || state === "none" ? undefined : state === "deleted" || state === "ended" ? (
      <JumpEventActions state={state} eventsHref={EVENTS_HREF} />
    ) : (
      <JumpEventActions
        state="upcoming"
        calendarHref={calendarHref ?? undefined}
        remind={{ active: remind.active, pending: remind.pending, onToggle: remind.toggle }}
        share={{ xHref: shareOnX, onCopyLink: () => void copyLink() }}
        shareNotice={[remind.failed ? "Couldn't update your reminder. Try again." : null, shareNotice].filter(Boolean).join(" ") || undefined}
      />
    );

  return (
    <SitesLayout active="play" overlayNav>
      <JumpPage>
        <JumpCard {...card} {...jumpInFor(card.jumpInHref, launch, referrer)} when={when} actions={actions} />
      </JumpPage>
    </SitesLayout>
  );
}
