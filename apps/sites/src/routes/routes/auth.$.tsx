import { redirect } from "react-router";

/**
 * `/auth` and any `/auth/…` path that names no page: the sign-in page, as decentraland/auth's catch-all does (auth@e081cc6
 * DefaultPage). A signed-in visitor goes straight on from there to the home page, and anyone else signs in, so old
 * links to the auth site land somewhere useful instead of a not-found page.
 */
export function loader() {
  throw redirect("/auth/login");
}

/** Never rendered: the loader always throws. Exporting a page keeps this a document route, not a resource. */
export default function AuthFallback() {
  return null;
}
