// from: shop@94584a5c:app/src/components/AuthorizeStep/AuthorizeStep.tsx
// The explicit approval a self-custody wallet grants before a MANA purchase: which contract may spend
// the buyer's MANA and why, counted when a basket needs several ("1 of 2"). The grant runs inside the
// buyer's click (wallets refuse unattributed wallet requests). A managed wallet never sees this.

import { useEffect, useRef, useState, type ReactNode } from "react";

import { Alert, Button, GeneralExternalLink, Modal, ShopManaMark, Step } from "@dcl/one-ui";
import { CHAIN, chainLabel } from "@shop/model/chain";
import { explorerAddressUrl } from "@shop/checkout/chain/explorer";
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
  NetworkFeeError,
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
   * is about to be asked for, once its network fee checked out, and `onCleared` once a clearing mined); throws on a
   * declined prompt or a failure.
   */
  grant(onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void): Promise<void>;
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
  // The approval the wallet was last asked for in the attempt under way: a step is "in your wallet" only once it is.
  const [asking, setAsking] = useState<DirectGrantLeg | null>(null);
  const spender = contractAt(auth.chainId, auth.spenderAddress);
  const network = chainLabel(auth.chainId);
  const markNetwork = auth.chainId === CHAIN.POLYGON || auth.chainId === CHAIN.AMOY ? "polygon" : "ethereum";
  /** MANA with its mark before the name, and its amount when given: "◎ 2.04 MANA". */
  const mana = (wei?: bigint): ReactNode => (
    <span className={styles.mana}>
      <ShopManaMark network={markNetwork} size={16} />
      {wei !== undefined ? `${formatMana(wei as ManaWei, { group: true })} MANA` : "MANA"}
    </span>
  );
  /** `text` with MANA's mark before each "MANA" in it (messages written as plain text, such as an error's). */
  const marked = (text: string): ReactNode =>
    text.split(/\bMANA\b/).flatMap((part, i) => (i === 0 ? [part] : [<span key={i}>{mana()}</span>, part]));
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
    setAsking(null);
    // Whether a clearing mined in this attempt: told on its own, before the new approval's fee is checked or asked for.
    let clearedNow = false;
    try {
      await grant(
        (next) => {
          if (!shown.current) return;
          setAsking(next);
          if (next === "reset") {
            // A clearing runs: two prompts again, naming the earlier allowance only while it is the one read before.
            learn({ ...known.current, state: "needed" });
            setProgress(1);
          } else if (clearedNow) {
            setProgress(2);
          } else {
            // The cap alone, its attempt's only prompt: after a clearing this step saw mine, still that one.
            learn({ state: known.current.state === "cleared" || known.current.state === "held-cleared" ? "cleared" : "none", stated: 0n });
          }
        },
        () => {
          clearedNow = true;
          if (!shown.current) return;
          // The clearing mined: the earlier allowance is gone whatever the new approval's check does, and the wallet asks
          // for nothing until that check passes.
          learn({ state: "cleared", stated: 0n });
          setAsking(null);
          setProgress(null);
        },
      );
      if (shown.current) authorized.current();
    } catch (e) {
      if (!shown.current) return;
      if (e instanceof DirectGrantInFlightError || e instanceof DirectGrantUnsettledError) {
        // An approval whose outcome isn't known holds the next: no count of prompts, nor the allowance read before, stands.
        // A clearing still being checked beside a covering allowance stays that: it may need no prompt at all.
        const cleared = known.current.state === "cleared" || known.current.state === "held-cleared";
        learn({ state: e.leg === "reset" ? (known.current.state === "checking" ? "checking" : "unknown") : cleared ? "held-cleared" : "held", stated: 0n });
      }
      // The clearing's own fee didn't check out: the earlier allowance still stands and has to be cleared first.
      if (e instanceof NetworkFeeError && e.leg === "reset") learn({ ...known.current, state: "needed" });
      setError(
        // The page's own guard refused it before the wallet got it: its words, not the buyer's turn-down.
        e instanceof RefusedBeforeWallet
          ? e.message
          : isRejection(e) && known.current.state === "cleared"
          ? "You declined the new approval in your wallet. The earlier one was already cleared, so this contract can't move your MANA now. Nothing was bought."
          : isRejection(e)
          ? "You declined the approval in your wallet."
          : e instanceof GrantNotRecordedError && known.current.state === "cleared"
          ? "This browser couldn't keep a record of the new approval, so it wasn't sent. The earlier one was already cleared, so this contract can't move your MANA now. Nothing was bought."
          : e instanceof GrantInProgressElsewhereError ||
              e instanceof DirectGrantInFlightError ||
              e instanceof DirectGrantUnsettledError ||
              e instanceof DirectGrantRecordError ||
              e instanceof AllowanceUnreadError ||
              e instanceof NetworkFeeError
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

  // The wallet's prompts as steps, while an earlier allowance is cleared before the cap (or was, this attempt).
  const stepped = !!direct && (clearing.state === "needed" || clearing.state === "cleared" || clearing.state === "held-cleared");
  const first = clearing.state === "needed" ? (busy && asking === "reset" ? "current" : "todo") : "done";
  const second = busy && asking === "cap" ? "current" : "todo";
  // How many times the wallet asks, where no steps already show it, and only once it is known. Beside an error that holds
  // a clearing of unknown outcome, the wallet asks nothing now: no estimate of prompts stands.
  const confirmations = !direct ? "1" : clearing.state === "none" ? "1" : clearing.state === "unknown" && !error ? "1 or 2" : null;
  const status =
    !direct || error
      ? null
      : clearing.state === "checking"
        ? "We first check how your earlier request to clear this approval ended. Your wallet asks for nothing until then."
        : clearing.state === "unknown"
          ? "We can't tell yet whether your earlier approval was cleared. If it wasn't, your wallet first asks to clear it, then to approve the new amount."
          : clearing.state === "held"
            ? "This browser can't tell yet how an earlier approval ended, so it won't send a new one until it knows."
            : clearing.state === "held-cleared"
              ? "This browser can't tell yet how the new approval ended, so it won't send another one until it knows."
              : null;
  const explorer = explorerAddressUrl(auth.chainId, auth.spenderAddress);
  // The contract by the name Decentraland's contract records give it (its signatures' name, which the Marketplace showed),
  // or by its whole address when the Shop doesn't know it: never a shortened one. Its link is to the exact address.
  const contractName = spender?.displayName ?? spender?.name ?? auth.spenderAddress;

  return (
    <Modal
      layout="titled"
      title={<>Approve {mana()} spending</>}
      subtitle={
        step && step.total > 1 ? (
          <span data-testid="authorize-step-count">
            Approval {step.index} of {step.total}
          </span>
        ) : undefined
      }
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
            {/* Off the relay's chain the wallet is asked only once its fee checked out: until then it is being checked. */}
            {busy ? (direct && !asking ? "Checking…" : "Confirm in your wallet…") : "Approve"}
          </Button>
        </>
      }
    >
      <div className={styles.root}>
        <p className={styles.lead}>
          {direct && requiredWei ? (
            <>Allow this contract to spend up to {mana(requiredWei)} from your wallet, the most this purchase can take.</>
          ) : (
            <>Allow this contract to spend {mana()} from your wallet for this purchase.</>
          )}
        </p>
        <dl className={styles.box}>
          <div className={styles.row}>
            <dt>Contract</dt>
            <dd>
              {explorer ? (
                <a
                  className={styles.contract}
                  href={explorer}
                  target="_blank"
                  rel="noopener noreferrer"
                  aria-label={`${contractName} (opens in a new tab)`}
                  data-testid="authorize-step-contract"
                >
                  {contractName}
                  <GeneralExternalLink size={14} aria-hidden="true" />
                </a>
              ) : (
                <span className={styles.contract} data-testid="authorize-step-contract">
                  {contractName}
                </span>
              )}
            </dd>
          </div>
          <div className={styles.row}>
            <dt>Network</dt>
            <dd>{network}</dd>
          </div>
          {requiredWei ? (
            <div className={styles.row}>
              <dt>{direct ? "Spending limit" : "This purchase"}</dt>
              <dd>{mana(requiredWei)}</dd>
            </div>
          ) : null}
          {confirmations ? (
            <div className={styles.row}>
              <dt>Wallet confirmations</dt>
              <dd data-testid="authorize-step-confirmations">{confirmations}</dd>
            </div>
          ) : null}
        </dl>
        {stepped ? (
          <div className={styles.stepsBlock} data-testid="authorize-step-reset">
            {/* The design system's Step, two of them down this list: each its own state (none is current while the wallet
                holds no prompt), its words and, while the wallet holds its prompt, the badge that says so. */}
            <ol className={styles.steps} aria-label="In your wallet">
              <Step
                number={1}
                state={first}
                label={
                  <>
                    {first === "done" ? (
                      "Earlier approval cleared"
                    ) : clearing.stated > 0n ? (
                      <>Clear the earlier approval of {mana(clearing.stated)}</>
                    ) : (
                      "Clear the earlier approval"
                    )}
                    {first === "current" ? <span className={styles.now}>In your wallet</span> : null}
                  </>
                }
              />
              <Step
                number={2}
                state={second}
                label={
                  <>
                    {/* Held: whether it was sent at all is the alert's to say (a lost wallet reply holds it too). */}
                    {clearing.state === "held-cleared" ? <>Approval of up to {mana(requiredWei)}: outcome unknown</> : <>Approve up to {mana(requiredWei)}</>}
                    {second === "current" ? <span className={styles.now}>In your wallet</span> : null}
                  </>
                }
              />
            </ol>
            {clearing.state === "needed" ? (
              <p className={styles.note}>
                Ethereum&apos;s {mana()} can&apos;t change an existing approval, so the earlier one is cleared first. Each step
                is a transaction with its own network fee.
              </p>
            ) : null}
          </div>
        ) : null}
        {status ? (
          <Alert tone="info" data-testid="authorize-step-status">
            {status}
          </Alert>
        ) : null}
        {error ? <Alert tone="error">{marked(error)}</Alert> : null}
        <div className={styles.notes}>
          {direct?.usdPegged ? (
            <p className={styles.note} data-testid="authorize-step-pegged">
              Priced in US dollars: the limit includes {String(USD_PEGGED_ALLOWANCE_BUFFER_PCT)}% extra in case {mana()}&apos;s
              rate moves before the sale.
            </p>
          ) : null}
          <p className={styles.note}>You can revoke it any time from the Shop settings.</p>
          <div aria-live="polite" data-testid="authorize-step-live" className={styles.visuallyHidden}>
            {busy && progress ? (
              <p data-testid="authorize-step-progress">
                {progress === 1 ? (
                  "Step 1 of 2: clear the earlier approval in your wallet."
                ) : (
                  <>Step 2 of 2: approve up to {formatMana((requiredWei ?? 0n) as ManaWei, { group: true })} MANA in your wallet.</>
                )}
              </p>
            ) : null}
          </div>
        </div>
      </div>
    </Modal>
  );
}
