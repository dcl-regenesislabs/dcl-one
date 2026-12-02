import { redirect } from "react-router";

import { EVENTS_PATH, legacyEventsHref } from "@/features/events/view";

import type { Route } from "./+types/whats-on_.$id";

/** Preserve old create links and event detail links. */
export function loader({ request, params }: Route.LoaderArgs) {
  const url = new URL(request.url);
  if (params.id === "new-event") return redirect(`${EVENTS_PATH}/new-event${url.search}`);
  return redirect(legacyEventsHref(url, params.id));
}
