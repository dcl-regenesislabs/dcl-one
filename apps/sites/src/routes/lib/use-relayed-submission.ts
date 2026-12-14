// The request page's side of a relayed request's answer (auth-relayed-submissions.ts, auth-relayed-owner.ts): who in
// this document owns the request's claim, how a request another page of this browser answered is followed, how an
// answer that sends nothing is given through the request's lock and record, and how the app is told (again) what a
// wallet answered. The page keeps its phases and its error, and the hook tells it where they go (`onPhase`); the hook
// alone keeps what became of the answer's delivery.
import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";

import type { authApiClient } from "./auth-api-client";
import type { SignatureDelivery } from "./auth-credits-views";
import { ownSubmission, submissionOwner, type OwnerView, type SubmissionOwner } from "./auth-relayed-owner";
import {
  asSettled,
  awaitRelayedSubmission,
  claimRelayedAnswer,
  markRelayedSubmissionDelivered,
  readRelayedSubmission,
  type Ending,
  type SettledSubmission,
  type Settlement,
  type SubmissionClaim,
  type SubmissionOutcome,
} from "./auth-relayed-submissions";
import { awaitRelaySettled, RELAY_POST_DEADLINE_MS } from "./auth-request-relay";
import type { ReadyRequest, RelayView } from "./auth-request-recovery";
import type { TransactionRoute } from "./auth-request-route";
import { failureCode } from "./auth-request-signer";
import type { MetaTransactionError } from "@/data/lib/creators/chain/metaTransaction";

/** The page's phases a request's answer moves it to. */
export type SubmissionPhase =
  | "ready"
  | "error"
  | "done"
  | "denied"
  | "fulfilled"
  | "unconfirmed"
  | "submitting_elsewhere"
  | "still_submitting"
  | "relaying_elsewhere"
  | "still_relaying_elsewhere"
  | "recovery_unavailable";

// What the app is told when a relayed call went to the relayer and nothing says it wasn't sent.
const SUBMISSION_UNCONFIRMED =
  "The transaction was signed and handed to Decentraland's relayer, but no answer says it wasn't sent, so it may still go through. Check the account's activity before trying again.";

// What a page shows when another page of this browser held the request's lock, without recording anything, for longer
// than a claim waits: nothing of this page's went out, and the reader can try again.
const ANSWER_NOT_SENT_BUSY = "Another tab of this browser was busy with this request, so your answer wasn't sent. Try again in a moment.";

// What a page shows for an answer it couldn't make durable: nothing would hold back another page's claim, so the app
// isn't told, and the request stays open.
const ANSWER_NOT_RECORDED =
  "This browser couldn't keep a record of this answer, so the app wasn't told and nothing was sent. The request stays open until it expires; to answer it, try again from an up-to-date browser that allows this site to store data.";

/**
 * How long a page waits for another page of this browser that is submitting the request's relayed call: past the
 * relayer's own deadline, so a page that is still running has recorded its answer by then.
 */
const SUBMITTER_WAIT_MS = RELAY_POST_DEADLINE_MS + 30_000;

/** What a page shows for a request as it ended in this browser (auth-relayed-submissions.ts). */
const ENDING_PHASE: Record<Ending, SubmissionPhase> = { sent: "done", unknown: "unconfirmed", denied: "denied", failed: "error" };

/**
 * The outcome the app is told for a relayed call whose fate is unknown. The relayer's own code and message, when it
 * answered with them, are kept in it.
 */
export function unconfirmedOutcome(err: MetaTransactionError | null): SubmissionOutcome {
  const diagnostic = err && err.cause === undefined ? ` The relayer answered ${err.code}: ${err.message}` : "";
  return { error: { code: failureCode(err), message: `${SUBMISSION_UNCONFIRMED}${diagnostic}` } };
}

type RelayedSubmissionInput = {
  /** The request's id. */
  id: string;
  authApi: ReturnType<typeof authApiClient>;
  request: ReadyRequest | null;
  route: TransactionRoute | null;
  /** Whether the page is still shown: nothing is set on a page that left. */
  mountedRef: MutableRefObject<boolean>;
  /** Moves the page to `phase`, showing `error` with it when one is given; without one the page's error stays. */
  onPhase: (phase: SubmissionPhase, error?: string) => void;
  /** Looks the request up again: another page sent nothing and let go of it. */
  onLookAgain: () => void;
};

export function useRelayedSubmission({
  id,
  authApi,
  request,
  route,
  mountedRef,
  onPhase,
  onLookAgain,
}: RelayedSubmissionInput) {
  // What became of an executed request's answer: the purchase outcome says it, rather than claim more than it knows.
  const [delivery, setDelivery] = useState<SignatureDelivery>("delivering");

  // The page's latest `onPhase`, so nothing here depends on the page handing over the same function each render.
  const onPhaseRef = useRef(onPhase);
  useEffect(() => {
    onPhaseRef.current = onPhase;
  }, [onPhase]);
  const moveTo = useCallback((phase: SubmissionPhase, error?: string) => onPhaseRef.current(phase, error), []);

  // This document's owner of the request's relayed answer (auth-relayed-owner.ts): the one this page claimed, or one a
  // page shown earlier in this document claimed (`adopted`), whose outcome then decides what this page shows. The page
  // only subscribes to it: leaving the page leaves the owner to finish telling the app and to let go of the lock.
  const [owned, setOwned] = useState<{ owner: SubmissionOwner; adopted: boolean } | null>(null);
  // The page shows an owner from the moment it claims: this holds its place until the effect below subscribes.
  const claimedRef = useRef<(() => void) | null>(null);
  useEffect(
    () => () => {
      claimedRef.current?.();
      claimedRef.current = null;
    },
    [],
  );
  useEffect(() => {
    if (!owned) return;
    const { owner, adopted } = owned;
    const follow = (view: OwnerView) => {
      setDelivery(view.delivery === "delivered" ? "delivered" : view.delivery === "failed" ? "failed" : "delivering");
      if (!adopted) return;
      // The page that claimed the request let go without an outcome: the request was answered elsewhere, or is looked up
      // again (pending, or with another device's call at the node's relay).
      if (view.abandoned === "answered") {
        moveTo("fulfilled");
        return;
      }
      if (view.abandoned) {
        onLookAgain();
        return;
      }
      if (!view.settlement) {
        moveTo("submitting_elsewhere");
        return;
      }
      const { outcome, ending } = view.settlement;
      moveTo(ENDING_PHASE[ending], ending === "failed" && "error" in outcome ? outcome.error.message : undefined);
    };
    follow(owner.view());
    const unsubscribe = owner.subscribe(follow);
    claimedRef.current?.();
    claimedRef.current = null;
    return unsubscribe;
  }, [owned, moveTo, onLookAgain]);

  // Hands a claim on the request to its owner for this document, and shows it here.
  const own = useCallback(
    (claim: SubmissionClaim, sender: string) => {
      const owner = ownSubmission(id, claim, sender, (to, outcome) => authApi.deliverOutcome(id, { sender: to, ...outcome }));
      if (mountedRef.current) {
        claimedRef.current?.();
        claimedRef.current = owner.subscribe(() => {});
        setOwned({ owner, adopted: false });
      }
      return owner;
    },
    [authApi, id, mountedRef],
  );

  // Tells the app how the request ended in this browser, from its record. The record stays as the request's marker until
  // the request expires; a report that doesn't get through leaves it undelivered, to be delivered again.
  const deliverSubmission = useCallback(
    async (sender: string, { outcome, ending }: Settlement) => {
      setDelivery("delivering");
      const delivered = await authApi.deliverOutcome(id, { sender, ...outcome });
      if (delivered) markRelayedSubmissionDelivered(id, { outcome, ending });
      if (mountedRef.current) setDelivery(delivered ? "delivered" : "failed");
    },
    [authApi, id, mountedRef],
  );

  // How a relayed request ended in this browser, as recorded: shown, and delivered unless the app already has it,
  // instead of anything to approve.
  const showSubmission = useCallback(
    async (submission: SettledSubmission, fallbackSender: string) => {
      const { outcome, ending } = submission;
      moveTo(ENDING_PHASE[ending], ending === "failed" && "error" in outcome ? outcome.error.message : undefined);
      if (submission.delivered) {
        setDelivery("delivered");
        return;
      }
      await deliverSubmission(submission.sender || fallbackSender, { outcome, ending });
    },
    [deliverSubmission, moveTo],
  );

  // A relayed request another page of this browser answered, or is answering. One claimed in this document is shown
  // from its owner. Otherwise the page holding the request's lock is waited for rather than guessed: once this page
  // holds the lock, a record still without an outcome was left by a page that never heard back, and is settled as
  // unknown; no record at all means that page sent nothing and let go, so the request is looked up again. A page still
  // holding the lock when the wait ends may yet record a hash: nothing is settled or told for it, and the reader can
  // check again.
  const followSubmission = useCallback(
    async (fallbackSender: string) => {
      const mine = submissionOwner(id);
      if (mine) {
        setOwned((current) => (current?.owner === mine ? current : { owner: mine, adopted: true }));
        return;
      }
      const recorded = readRelayedSubmission(id);
      const known = recorded && asSettled(recorded);
      if (known) {
        await showSubmission(known, fallbackSender);
        return;
      }
      moveTo("submitting_elsewhere");
      const settled = await awaitRelayedSubmission(id, SUBMITTER_WAIT_MS, unconfirmedOutcome(null));
      if (!mountedRef.current) return;
      if (settled === "pending") {
        moveTo("still_submitting");
        return;
      }
      // The page that held the request told the app an outcome this browser couldn't keep.
      if (settled === "delivered") {
        moveTo("fulfilled");
        return;
      }
      if (settled === "unrecoverable") {
        moveTo("recovery_unavailable");
        return;
      }
      if (!settled) {
        onLookAgain();
        return;
      }
      await showSubmission(settled, fallbackSender);
    },
    [showSubmission, onLookAgain, id, mountedRef, moveTo],
  );

  // A request whose call the node's relay took, from another device or in an earlier post: the node holds that call's
  // claim and tells the app its outcome, so nothing is signed, sent or told from here. The page shows the call's state,
  // following one still being sent until it settles; one the node let go (it proved nothing was sent) is looked up
  // again.
  const followingRelayRef = useRef(false);
  const followAbortRef = useRef<AbortController | null>(null);
  useEffect(() => () => followAbortRef.current?.abort(), []);
  const followRelay = useCallback(
    async (relay: RelayView) => {
      // A page that left follows nothing: an answer reaching it late (its post's, say) shows nothing and asks nothing.
      // A page that adopted its claim looks the request up for itself.
      if (!mountedRef.current) return;
      followingRelayRef.current = true;
      setDelivery("delivered");
      if (relay.state === "sent") {
        moveTo("done");
        return;
      }
      if (relay.state === "unknown") {
        moveTo("unconfirmed");
        return;
      }
      moveTo("relaying_elsewhere");
      // One follow at a time; leaving the page stops it, the request in flight included.
      followAbortRef.current?.abort();
      const follow = new AbortController();
      followAbortRef.current = follow;
      const settled = await awaitRelaySettled(id, authApi.loadRequest, { signal: follow.signal });
      if (!mountedRef.current || follow.signal.aborted) return;
      switch (settled.kind) {
        case "sent":
          moveTo("done");
          return;
        case "unknown":
          moveTo("unconfirmed");
          return;
        case "fulfilled":
          moveTo("fulfilled");
          return;
        case "released":
          followingRelayRef.current = false;
          onLookAgain();
          return;
        case "pending":
          moveTo("still_relaying_elsewhere");
      }
    },
    [authApi, id, mountedRef, moveTo, onLookAgain],
  );

  // A wallet's answer to a request that isn't relayed, kept once the wallet gave it: the app is told it, and told it
  // again from here if that report didn't get through, without asking the wallet again.
  const directAnswerRef = useRef<{ sender: string; result: unknown } | null>(null);
  const keepDirectAnswer = useCallback((answer: { sender: string; result: unknown }) => {
    directAnswerRef.current = answer;
  }, []);
  const deliverDirectAnswer = useCallback(async () => {
    const answer = directAnswerRef.current;
    if (!answer) return;
    setDelivery("delivering");
    const delivered = await authApi.deliverOutcome(id, answer);
    if (mountedRef.current) setDelivery(delivered ? "delivered" : "failed");
  }, [authApi, id, mountedRef]);

  // "Tell the app again" and "Check again": an outcome this page or this document's owner holds is told again; a call the
  // node's relay holds is asked about again; any other is followed.
  const onFollowSubmission = useCallback(() => {
    if (followingRelayRef.current) {
      void followRelay({ state: "in_flight" });
      return;
    }
    if (directAnswerRef.current) {
      void deliverDirectAnswer();
      return;
    }
    const owner = owned?.owner;
    if (owner?.view().settlement) {
      owner.deliver();
      return;
    }
    void followSubmission(request?.sender ?? "");
  }, [owned, followSubmission, followRelay, request, deliverDirectAnswer]);

  // Gives the request a terminal answer that sends nothing through the relayer: a denial, the wallet's refusal, a
  // failure. For a relayed request, the page first claims the request (auth-relayed-submissions.ts): a page that loses
  // to another one (submitting the call, or answered first) follows that page instead of telling the app something
  // else, and a page that can't store the claim record tells the app nothing, since nothing would hold back another
  // page's claim. `show` shows this page's own answer.
  const answerRequest = useCallback(
    async (sender: string, answer: Settlement, show: () => void) => {
      if (route?.kind !== "relayed" || !request) {
        await authApi.reportOutcome(id, { sender, ...answer.outcome });
        show();
        return;
      }
      const claim = await claimRelayedAnswer(id, sender, Date.parse(request.expiration));
      if (claim === "taken") {
        // Taken by a page that recorded nothing and held on past the wait: this answer isn't sent, and the reader is told.
        if (!readRelayedSubmission(id)) {
          moveTo("ready", ANSWER_NOT_SENT_BUSY);
          return;
        }
        await followSubmission(sender);
        return;
      }
      if (claim === "unrecorded") {
        moveTo("error", ANSWER_NOT_RECORDED);
        return;
      }
      const owner = own(claim, sender);
      show();
      owner.settle(answer);
    },
    [route, request, authApi, id, followSubmission, own, moveTo],
  );

  // The page's own answers' delivery: a wallet's answer about to be told, or one whose telling failed before the hook
  // could deliver it.
  const markDelivering = useCallback(() => setDelivery("delivering"), []);
  const markDeliveryFailed = useCallback(() => setDelivery("failed"), []);

  return {
    delivery,
    markDelivering,
    markDeliveryFailed,
    own,
    followSubmission,
    followRelay,
    answerRequest,
    keepDirectAnswer,
    deliverDirectAnswer,
    onFollowSubmission,
  };
}
