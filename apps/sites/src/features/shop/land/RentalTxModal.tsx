// from: marketplace@f3956826:webapp/src/components/Modals/{ClaimLandModal/ClaimLandModal,RemoveRentalModal/
// RemoveRentalModal,SubmitTransactionModal/SubmitTransactionModal}.tsx
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
// Claim a LAND back from the Rentals contract, or remove a rental listing: one transaction each, paid
// in the network's gas by the owner. A transaction that is sent but not confirmed is shown as pending
// with its link, and never offered again.

import { useReviewAttempts } from "@dcl/one-ui/apps/shop/checkout/useReviewAttempts";
import { useState, type RefObject } from "react";

import { Button, Modal } from "@dcl/one-ui";
import type { Eip1193Provider } from "@web-core/auth/eip1193";
import type { ShopClient } from "@shop/api/shop";
import { txHref } from "@dcl/one-ui/apps/shop/land/evm";
import { type RentalListing } from "@shop/land/rentalTerms";
import { claimAsset, removeRental, type RentalTxStage } from "./rentals";
import { txOutcome, type TxOutcome } from "./txText";
import "./land.css";

export type RentalTxKind = "claim" | "remove";

export type RentalTxModalProps = {
  kind: RentalTxKind;
  asset: { chainId: number; contractAddress: string; tokenId: string; openRentalId: string | null; category: "parcel" | "estate" };
  rental: RentalListing;
  account: string;
  provider: Eip1193Provider;
  client?: ShopClient;
  onClose(): void;
  onDone(rental: RentalListing): void;
  returnFocusRef?: RefObject<HTMLElement | null>;
  timing?: { poll?: { retries?: number; delayMs?: number }; wait?: { pollMs?: number; timeoutMs?: number } };
};

const STAGE_TEXT: Partial<Record<RentalTxStage, string>> = {
  "awaiting-confirmation": "Confirm the transaction in your wallet to continue.",
  confirming: "Waiting for the network to confirm the transaction…",
  indexing: "Confirmed. Updating the listing…",
};

export default function RentalTxModal({ kind, asset, rental, account, provider, client, onClose, onDone, returnFocusRef, timing }: RentalTxModalProps) {
  const assetWord = asset.category === "estate" ? "Estate" : "Parcel";
  const [stage, setStage] = useState<RentalTxStage | null>(null);
  const [txHash, setTxHash] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TxOutcome | null>(null);
  const busy = stage !== null && outcome === null;
  // Each press is the owner's confirmation (`@shop/model/review`), ended when the modal goes.
  const attempts = useReviewAttempts();
  const sent = txHash !== null;

  const title = kind === "claim" ? `Claim ${assetWord}` : "Remove listing";

  const go = async () => {
    setOutcome(null);
    setStage("awaiting-confirmation");
    const common = {
      provider,
      review: attempts.begin(),
      account,
      client,
      asset,
      onStage: (s: RentalTxStage, hash?: string) => {
        setStage(s);
        if (hash) setTxHash(hash);
      },
      poll: timing?.poll,
      wait: timing?.wait,
    };
    try {
      const out = kind === "claim" ? await claimAsset({ ...common, rental }) : await removeRental(common);
      setStage(null);
      onDone(out.rental);
    } catch (e) {
      setOutcome(txOutcome(e));
    }
  };

  return (
    <Modal
      title={title}
      onClose={onClose}
      dismissible={!busy}
      closeButton={!busy}
      returnFocusRef={returnFocusRef}
      className="shop-land-dialog"
    >
      <div className="shop-land-modal">
        {kind === "claim" ? (
          <p>Are you sure you want to claim your {assetWord.toLowerCase()} back? It returns to your wallet and its rental listing ends.</p>
        ) : (
          <p>Are you sure you want to remove your listing? The signed listing stops being valid on-chain.</p>
        )}
        <p>This requires a transaction, and you will need to cover its network fee.</p>

        {busy && stage && STAGE_TEXT[stage] ? (
          <p role="status" aria-live="polite">
            {STAGE_TEXT[stage]}
          </p>
        ) : null}

        {outcome ? (
          <div className={`shop-land-note ${outcome.kind === "failed" ? "shop-land-note--error" : "shop-land-note--warn"}`} role={outcome.kind === "failed" ? "alert" : "status"}>
            <p>{outcome.text}</p>
          </div>
        ) : null}

        {txHash ? (
          <p>
            <a href={txHref(asset.chainId, txHash)} target="_blank" rel="noreferrer">
              View transaction
            </a>
          </p>
        ) : null}

        <div className="shop-land-actions">
          {!sent && (!outcome || outcome.kind === "declined" || (outcome.kind === "failed" && outcome.retry)) ? (
            <Button size="md" onClick={go} disabled={busy} tone={kind === "remove" ? "danger" : undefined}>
              {busy ? "Working…" : outcome ? "Try again" : title}
            </Button>
          ) : null}
          <Button size="md" variant="secondary" onClick={onClose} disabled={busy}>
            {sent && outcome ? "Close" : "Cancel"}
          </Button>
        </div>
      </div>
    </Modal>
  );
}
