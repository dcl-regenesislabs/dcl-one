// from: shop@94584a5c:app/src/components/AuthorizeStep/AuthorizeStep.tsx
// The explicit approval a self-custody wallet grants before a MANA purchase: which contract may spend
// the buyer's MANA and why, counted when a basket needs several ("1 of 2"). The grant runs inside the
// buyer's click (wallets refuse unattributed wallet requests). A managed wallet never sees this.

import { useEffect, useRef, useState } from "react";

import { Button, Modal } from "@dcl/one-ui";
import { shortAddress } from "@shop/model/address";
import { chainLabel } from "@shop/model/chain";
import { formatMana, type ManaWei } from "@shop/model/money";
import { contractAt } from "@dcl/one-ui/apps/shop/checkout/chain/contracts";
import { TxPendingError } from "@dcl/one-ui/apps/shop/checkout/chain/wallet";
import {
  ExactGrantUnavailableError,
  GrantCancelledError,
  GrantInProgressElsewhereError,
  GrantNotInEffectError,
  GrantNotRecordedError,
  GrantUncheckedError,
  isAuthorizationPending,
  type ShopAuthorization,
} from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import {
  AllowanceUnreadError,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  type DirectGrantLeg,
} from "@dcl/one-ui/apps/shop/checkout/lib/directGrant";
import type { DirectApproval } from "@dcl/one-ui/apps/shop/checkout/purchase/executor";
import { USD_PEGGED_ALLOWANCE_BUFFER_PCT } from "@shop/checkout/lib/allowance";
import { friendlyError, isRejection } from "@shop/checkout/lib/errors";
import styles from "./AuthorizeStep.module.css";

export type AuthorizeStepProps = {
  auth: ShopAuthorization;
  step?: { index: number; total: number };
  requiredWei?: bigint;
  /**
   * Off the relay's chain: the wallet grants exactly `requiredWei`, the most the sale can pull (`grantDirect`), shown as
   * that cap; `usdPegged` when a USD-pegged price makes it more than the price; `replaces`, a short allowance other than
   * zero the wallet first clears, so it asks twice.
   */
  direct?: DirectApproval;
  /**
   * Grants the approval (lib/authorizations setAuthorization, or grantDirect, which tells `onLeg` which approval the wallet
   * is about to be asked for); throws on a declined prompt or a failure.
   */
  grant(onLeg?: (leg: DirectGrantLeg) => void): Promise<void>;
  onAuthorized(): void;
  onCancel(): void;
  closeOnEscape?: boolean;
};

export default function AuthorizeStep({ auth, step, requiredWei, direct, grant, onAuthorized, onCancel, closeOnEscape }: AuthorizeStepProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The approval the wallet is asked for now, off the relay's chain; and whether one cleared an earlier allowance, read
  // before the step or found when it ran (the wallet then asks twice).
  const [leg, setLeg] = useState<DirectGrantLeg | null>(null);
  const [resets, setResets] = useState(false);
  const twice = !!direct && ((direct.replaces ?? 0n) > 0n || resets);
  const spender = contractAt(auth.chainId, auth.spenderAddress);
  const spenderName = spender?.label ?? shortAddress(auth.spenderAddress);
  // The grant waits on the wallet: what follows it is the step's callback as it is then, never the one the click saw, and
  // nothing once the step is gone (its purchase moved on meanwhile).
  const authorized = useRef(onAuthorized);
  authorized.current = onAuthorized;
  const shown = useRef(true);
  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
    };
  }, []);

  async function authorize() {
    setBusy(true);
    setError(null);
    // The cap is asked for after a clearing only once that clearing mined: declined then, the earlier approval is gone.
    let cleared = false;
    let last: DirectGrantLeg | null = null;
    try {
      await grant((next) => {
        if (next === "reset") setResets(true);
        if (next === "cap" && last === "reset") cleared = true;
        last = next;
        if (shown.current) setLeg(next);
      });
      if (shown.current) authorized.current();
    } catch (e) {
      if (!shown.current) return;
      setLeg(null);
      setError(
        isRejection(e) && cleared
          ? `You declined the new approval in your wallet. The earlier one was already cleared, so ${spenderName} can't move your MANA now. Nothing was bought.`
          : isRejection(e)
          ? "You declined the approval in your wallet."
          : e instanceof GrantInProgressElsewhereError ||
              e instanceof DirectGrantInFlightError ||
              e instanceof DirectGrantUnsettledError ||
              e instanceof DirectGrantRecordError ||
              e instanceof AllowanceUnreadError
            ? e.message
            : isAuthorizationPending(e) || e instanceof TxPendingError
              ? "Your approval was sent and is still confirming. Try again in a moment: no second approval goes out until it lands."
              : e instanceof GrantNotRecordedError ||
                  e instanceof ExactGrantUnavailableError ||
                  e instanceof GrantCancelledError ||
                  e instanceof GrantNotInEffectError ||
                  e instanceof GrantUncheckedError
                ? e.message
                : friendlyError(e, "The approval didn't go through. Try again."),
      );
      setBusy(false);
    }
  }

  return (
    <Modal
      title="Approve MANA spending"
      onClose={onCancel}
      dismissible={!busy}
      closeOnBackdrop={false}
      closeOnEscape={closeOnEscape}
      closeButton={!busy}
      data-testid="authorize-step"
      actions={
        <>
          <Button size="md" variant="outline" onClick={onCancel} disabled={busy}>Cancel</Button>
          <Button size="md" onClick={() => void authorize()} disabled={busy} data-testid="authorize-step-action">
            {busy ? "Confirm in your wallet…" : "Approve"}
          </Button>
        </>
      }
    >
      <div className={styles.root}>
        {step && step.total > 1 ? (
          <span className={styles.count} data-testid="authorize-step-count">
            {step.index} of {step.total}
          </span>
        ) : null}
        {direct && requiredWei ? (
          <p>
            To buy with MANA, let <b>{spenderName}</b> on {chainLabel(auth.chainId)} move up to{" "}
            <b>{formatMana(requiredWei as ManaWei, { group: true })} MANA</b> from your wallet, the most this purchase can take.
            {twice ? " Your wallet asks you to confirm twice." : " Your wallet asks you to confirm it once."}
          </p>
        ) : (
          <p>
            To buy with MANA, let <b>{spenderName}</b> on {chainLabel(auth.chainId)} move MANA from your wallet
            {requiredWei ? (
              <>
                {" "}
                (this purchase needs <b>{formatMana(requiredWei as ManaWei, { group: true })} MANA</b>)
              </>
            ) : null}
            . Your wallet asks you to confirm it once.
          </p>
        )}
        {twice ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            {direct?.replaces ? (
              <>
                It already lets {spenderName} move {formatMana(direct.replaces as ManaWei, { group: true })} MANA, and
                Ethereum&apos;s MANA can&apos;t change one approval amount into another.
              </>
            ) : (
              <>Ethereum&apos;s MANA can&apos;t change one approval amount into another.</>
            )}{" "}
            So your wallet first asks to clear the earlier approval, then to approve the new amount: two transactions, each
            with its own network fee.
          </p>
        ) : null}
        {direct?.usdPegged ? (
          <p className={styles.note} data-testid="authorize-step-pegged">
            This price is set in US dollars, so its MANA is fixed when the sale goes through: the approval allows{" "}
            {String(USD_PEGGED_ALLOWANCE_BUFFER_PCT)}% more in case MANA&apos;s rate moves before then.
          </p>
        ) : null}
        <p className={styles.note}>You can revoke it any time from the Shop settings.</p>
        {busy && twice && leg ? (
          <p className={styles.note} data-testid="authorize-step-progress" aria-live="polite">
            {leg === "reset" ? (
              "Step 1 of 2: clear the earlier approval in your wallet."
            ) : (
              <>Step 2 of 2: approve up to {formatMana((requiredWei ?? 0n) as ManaWei, { group: true })} MANA in your wallet.</>
            )}
          </p>
        ) : null}
        {error ? (
          <p className={styles.error} role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </Modal>
  );
}
