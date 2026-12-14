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
import { RefusedBeforeWallet, TxPendingError } from "@dcl/one-ui/apps/shop/checkout/chain/wallet";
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
   * zero the wallet first clears, so it asks twice; `heldClearing`, a clearing this browser holds whose outcome isn't known,
   * checked before the wallet is asked anything.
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

/**
 * What the step knows of an earlier allowance the wallet clears before the cap (off the relay's chain): `needed` while it
 * stands, read before the step or found once the grant runs; `cleared` once its clearing mined; `unknown` while a clearing's
 * outcome isn't known; `held` while a cap's outcome isn't known, and nothing new goes out (`held-cleared` after a clearing
 * this step saw mine); `checking` while a clearing this browser holds is checked beside an allowance that covered the sale
 * (its outcome alone decides whether anything is asked); `none` with nothing to clear. `stated` is the earlier allowance it
 * can still name (0n once it no longer can), and `for` the `direct` it was learned for: another one starts again from its own.
 */
type Clearing = { for?: DirectApproval; state: "needed" | "cleared" | "unknown" | "held" | "held-cleared" | "checking" | "none"; stated: bigint };

function readClearing(direct?: DirectApproval): Clearing {
  if (direct?.heldClearing) return { for: direct, state: direct.heldClearing === "covered" ? "checking" : "unknown", stated: 0n };
  const stated = direct?.replaces ?? 0n;
  return { for: direct, state: stated > 0n ? "needed" : "none", stated };
}

export default function AuthorizeStep({ auth, step, requiredWei, direct, grant, onAuthorized, onCancel, closeOnEscape }: AuthorizeStepProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [learned, setLearned] = useState<Clearing>(() => readClearing(direct));
  const clearing = learned.for === direct ? learned : readClearing(direct);
  const known = useRef(clearing);
  known.current = clearing;
  function learn(next: Omit<Clearing, "for">) {
    known.current = { ...next, for: direct };
    setLearned(known.current);
  }
  // Which of a clearing's two prompts the wallet holds now, for the attempt under way.
  const [progress, setProgress] = useState<1 | 2 | null>(null);
  // Two prompts while an earlier allowance stands, and through the cap that follows its clearing.
  const twice = !!direct && (clearing.state === "needed" || (busy && progress === 2));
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
    // A retry names its prompt only once the wallet gets it: nothing is left from the attempt before.
    setProgress(null);
    let last: DirectGrantLeg | null = null;
    try {
      await grant((next) => {
        const was = last;
        last = next;
        if (!shown.current) return;
        if (next === "reset") {
          // A clearing runs: two prompts again, naming the earlier allowance only while it is the one read before.
          learn({ ...known.current, state: "needed" });
          setProgress(1);
        } else if (was === "reset") {
          // The cap is asked for after a clearing only once that clearing mined: the earlier allowance is gone.
          learn({ state: "cleared", stated: 0n });
          setProgress(2);
        } else {
          // The cap alone, its attempt's only prompt: after a clearing this step saw mine, still that one.
          learn({ state: known.current.state === "cleared" || known.current.state === "held-cleared" ? "cleared" : "none", stated: 0n });
        }
      });
      if (shown.current) authorized.current();
    } catch (e) {
      if (!shown.current) return;
      if (e instanceof DirectGrantInFlightError || e instanceof DirectGrantUnsettledError) {
        // An approval whose outcome isn't known holds the next: no count of prompts, nor the allowance read before, stands.
        // A clearing still being checked beside a covering allowance stays that: it may need no prompt at all.
        const cleared = known.current.state === "cleared" || known.current.state === "held-cleared";
        learn({ state: e.leg === "reset" ? (known.current.state === "checking" ? "checking" : "unknown") : cleared ? "held-cleared" : "held", stated: 0n });
      }
      setError(
        // The page's own guard refused it before the wallet got it: its words, not the buyer's turn-down.
        e instanceof RefusedBeforeWallet
          ? e.message
          : isRejection(e) && known.current.state === "cleared"
          ? `You declined the new approval in your wallet. The earlier one was already cleared, so ${spenderName} can't move your MANA now. Nothing was bought.`
          : isRejection(e)
          ? "You declined the approval in your wallet."
          : e instanceof GrantNotRecordedError && known.current.state === "cleared"
          ? `This browser couldn't keep a record of the new approval, so it wasn't sent. The earlier one was already cleared, so ${spenderName} can't move your MANA now. Nothing was bought.`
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
            {twice
              ? " Your wallet asks you to confirm twice."
              : clearing.state === "unknown"
                ? " Your wallet may ask you to confirm twice."
                : clearing.state === "held" || clearing.state === "held-cleared" || clearing.state === "checking"
                  ? null
                  : " Your wallet asks you to confirm it once."}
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
        {direct && clearing.state === "needed" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            {clearing.stated > 0n ? (
              <>
                It already lets {spenderName} move {formatMana(clearing.stated as ManaWei, { group: true })} MANA, and
                Ethereum&apos;s MANA can&apos;t change one approval amount into another.
              </>
            ) : (
              <>Ethereum&apos;s MANA can&apos;t change one approval amount into another.</>
            )}{" "}
            So your wallet first asks to clear the earlier approval, then to approve the new amount: two transactions, each
            with its own network fee.
          </p>
        ) : direct && clearing.state === "cleared" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            {busy && progress === 2
              ? "Your earlier approval is cleared. Your wallet now asks to approve the new amount, the second of the two transactions, with its own network fee."
              : "Your earlier approval is cleared, so only the new amount is left to approve: one transaction, with its own network fee."}
          </p>
        ) : direct && clearing.state === "held" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            This browser can&apos;t tell yet how an earlier MANA approval ended, so it won&apos;t send a new one until it knows.
          </p>
        ) : direct && clearing.state === "held-cleared" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            Your earlier approval is cleared, but this browser can&apos;t tell yet how the new approval ended, so it won&apos;t
            send another one until it knows.
          </p>
        ) : direct && clearing.state === "checking" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            Your earlier request to clear your MANA approval hasn&apos;t been confirmed yet, so this browser checks how it ended
            before your wallet asks you for anything.
          </p>
        ) : direct && clearing.state === "unknown" ? (
          <p className={styles.note} data-testid="authorize-step-reset">
            This browser can&apos;t tell yet whether your earlier approval was cleared. If it wasn&apos;t, your wallet first asks
            to clear it, then to approve the new amount: two transactions, each with its own network fee.
          </p>
        ) : null}
        {direct?.usdPegged ? (
          <p className={styles.note} data-testid="authorize-step-pegged">
            This price is set in US dollars, so its MANA is fixed when the sale goes through: the approval allows{" "}
            {String(USD_PEGGED_ALLOWANCE_BUFFER_PCT)}% more in case MANA&apos;s rate moves before then.
          </p>
        ) : null}
        {/* One grid item: the live region is there, empty, before the first prompt, so each line put in it is announced. */}
        <div>
          <p className={styles.note}>You can revoke it any time from the Shop settings.</p>
          <div aria-live="polite" data-testid="authorize-step-live">
            {busy && progress ? (
              <p className={`${styles.note} ${styles.progress}`} data-testid="authorize-step-progress">
                {progress === 1 ? (
                  "Step 1 of 2: clear the earlier approval in your wallet."
                ) : (
                  <>Step 2 of 2: approve up to {formatMana((requiredWei ?? 0n) as ManaWei, { group: true })} MANA in your wallet.</>
                )}
              </p>
            ) : null}
          </div>
        </div>
        {error ? (
          <p className={styles.error} role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </Modal>
  );
}
