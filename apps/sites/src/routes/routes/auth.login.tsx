import { useLoaderData } from "react-router";

import { referrerFromPath, signInReferrer } from "@/core/lib/referrer";
import { signInLayoutVariant } from "@/data/lib/auth/sign-in-flags.server";
import LoginPage from "@/features/auth/login/LoginPage";
import { isNewUserLink, requestedOption } from "@/features/auth/login/options";
import { safeRedirectTarget } from "@/features/auth/login/redirect";

import { resolveAuthApiUrl } from "../lib/auth-deeplink";

import type { Route } from "./+types/auth.login";

export function meta(_args: Route.MetaArgs) {
  return [{ title: "Decentraland | Authorization" }];
}

export async function loader({ request }: Route.LoaderArgs) {
  const url = new URL(request.url);
  const redirectTo = url.searchParams.get("redirectTo");
  const target = safeRedirectTarget(redirectTo, url);
  return {
    redirectTo,
    referrer: signInReferrer(url.searchParams) ?? referrerFromPath(target, url.origin),
    // the method the player already picked in the Explorer, started at once
    loginMethod: requestedOption(url.searchParams.get("loginMethod")),
    walletSwitch: url.searchParams.get("walletSwitch") === "1",
    // a link for someone without an account yet (`?newUser` and its spellings): the page asks them to create one
    newUser: isNewUserLink(url.searchParams),
    layoutVariant: await signInLayoutVariant(),
    // Magic's publishable key: public by design, but deployment configuration, so it comes from the environment.
    magicApiKey: process.env.MAGIC_API_KEY || null,
    // the sign-in relay, whose clock a new session's is checked against
    authApiUrl: resolveAuthApiUrl(process.env.AUTH_API_URL, url.host),
  };
}

export default function AuthLoginRoute() {
  const { redirectTo, referrer, layoutVariant, magicApiKey, loginMethod, walletSwitch, newUser, authApiUrl } = useLoaderData<typeof loader>();
  return (
    <LoginPage
      redirectTo={redirectTo}
      referrer={referrer}
      layoutVariant={layoutVariant}
      magicApiKey={magicApiKey}
      loginMethod={loginMethod}
      walletSwitch={walletSwitch}
      newUser={newUser}
      authApiUrl={authApiUrl}
    />
  );
}
