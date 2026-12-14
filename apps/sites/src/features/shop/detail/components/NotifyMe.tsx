// from: shop@2d3bf62:app/src/components/NotifyMe/NotifyMe.tsx, NotifyMe.styles.ts

import { useState, type FormEvent } from "react";

import { Alert, Button, FieldError, useShopQuery } from "@dcl/one-ui";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { pdpText } from "@shop/detail/lib/copy";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import accessibility from "../../ShopAccessibility.module.css";

const isEmailish = (v: string) => /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v.trim());

export default function NotifyMe({ contractAddress, itemId, chainId }: { contractAddress: string; itemId: string; chainId: number }) {
  const wallet = useShopWallet();
  const signedIn = wallet.session.kind !== "signedOut" && !!wallet.account;
  const [email, setEmail] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const [error, setError] = useState(false);
  const status = useShopQuery(
    signedIn ? ["notify-request", contractAddress, itemId, wallet.account] : null,
    (signal) => shopClient().notify.list<{ data?: { subscribed?: boolean } } | { subscribed?: boolean }>({ contractAddress, itemId }, { signal }),
    { staleMs: 60_000 },
  );
  const body = status.data as { data?: { subscribed?: boolean }; subscribed?: boolean } | undefined;
  const subscribed = submitted || !!(body?.subscribed ?? body?.data?.subscribed);

  // Figma pdp-buy-section, types not-on-sale and notify-me. The request is signed by the wallet, so a visitor signed out
  // signs in first (Figma draws the signed-in field only).
  if (!signedIn) {
    return wallet.host?.onSignIn ? (
      <div className="shop-notify">
        <p className="shop-notify__lead">{pdpText("notifyMe.lead")}</p>
        <Button variant="primary" size="lg" className="shop-notify__signin" onClick={wallet.host.onSignIn} data-testid="notify-signin">
          {pdpText("notifyMe.signInCta")}
        </Button>
      </div>
    ) : null;
  }
  if (subscribed) {
    return (
      <Alert tone="success" data-testid="notify-subscribed">
        {pdpText("notifyMe.subscribedBody")}
      </Alert>
    );
  }
  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    if (!isEmailish(email) || submitting) return;
    setSubmitting(true);
    setError(false);
    try {
      await shopClient().notify.create({ contractAddress, itemId, chainId, email: email.trim() });
      setSubmitted(true);
    } catch {
      setError(true);
    } finally {
      setSubmitting(false);
    }
  }
  return (
    <form className="shop-notify" onSubmit={(e) => void onSubmit(e)} data-testid="notify">
      <p className="shop-notify__lead">{pdpText("notifyMe.lead")}</p>
      <div className="shop-notify__row">
        <label className="shop-notify__field">
          <span className={accessibility.visuallyHidden}>{pdpText("notifyMe.emailLabel")}</span>
          <input type="email" required value={email} placeholder={pdpText("notifyMe.emailPlaceholder")} onChange={(e) => setEmail(e.target.value)} />
        </label>
        <Button type="submit" variant="primary" size="lg" disabled={submitting || !isEmailish(email)} loading={submitting}>
          {pdpText("notifyMe.cta")}
        </Button>
      </div>
      {/* The kit's field error (its warning icon and line). The field and its button stay this layout's: Figma's
          notify-me sets a dark 48px field beside the large button, which neither SubmitField (a light field with the
          button inside) nor InputField (its own label and frame) draws. */}
      {error ? (
        <div role="alert">
          <FieldError>{pdpText("notifyMe.error")}</FieldError>
        </div>
      ) : null}
    </form>
  );
}
