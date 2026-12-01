// from: auth@e081cc6:src/components/Pages/RequestPage/Views/CreditsPurchase (CreditsPurchaseView, CreditsPurchaseItem,
//       CreditsPurchasePrice, CreditsPurchaseDetails, CreditsPurchaseOutcomeView), src/modules/translations/en.json
//       (`credits_purchase.*`, `request.transaction_dialog.callback_code_notice`). decentraland/auth is Apache-2.0.
// The credits purchase screens. Every fact on them comes out of the signed bytes or the verified charge; the item's name
// and picture only name it. Approving signs and hands the signature back to the app, which submits it: the outcome
// screen never says the purchase went through, since this page can't know.
import { formatEther, formatUnits } from "viem";
import { Button } from "@dcl/one-ui";

import type { CreditsPricing, CreditsReview } from "./auth-credits-review";
import { chainName } from "./auth-relay-facts";
import { Acknowledgment, ApprovalFooter, CodeAcknowledgment, VerificationCode } from "./auth-request-parts";
import styles from "./auth-request.module.css";

/** Where a signature that exists stands: being handed back, handed back, or never received by the app. */
export type SignatureDelivery = "delivering" | "delivered" | "failed";

const CALLBACK_CODE_NOTICE =
  "An address used by this call has no contract code now. Code could be deployed there before the call executes, and that code could make the call do more than these details say.";

function formatTimestamp(seconds: bigint): string {
  const ms = Number(seconds) * 1000;
  const date = new Date(ms);
  return Number.isFinite(ms) && !Number.isNaN(date.getTime()) ? date.toLocaleString() : seconds.toString();
}

function Item({ review }: { review: CreditsReview }) {
  const { asset } = review.purchase;
  const id = asset.kind === "collection_item" ? asset.itemId : asset.tokenId;
  const name = review.item?.name || `Item #${id}`;
  return (
    <>
      {review.item?.imageUrl ? <img src={review.item.imageUrl} alt={name} className={styles.thumbnail} /> : null}
      <div className={styles.name} data-testid="credits-purchase-item-name">
        {name}
      </div>
      {review.item ? (
        <span className={`${styles.chip} ${styles.rarity}`}>{review.item.rarity}</span>
      ) : (
        <div className={styles.identifiers} data-testid="credits-purchase-item-identifiers">
          {asset.kind === "collection_item" ? "Collection" : "Contract"} {asset.contractAddress} {"\u{b7}"}{" "}
          {asset.kind === "collection_item" ? "item" : "token"} {id}
        </div>
      )}
    </>
  );
}

function Price({ pricing, note = true }: { pricing: CreditsPricing; note?: boolean }) {
  return (
    <>
      <div className={styles.price} data-testid="credits-purchase-price" data-pricing={pricing.kind}>
        {pricing.credits.toString()} credits
      </div>
      {pricing.kind === "converted" && note ? (
        <div className={`${styles.text} ${styles.small}`} data-testid="credits-purchase-price-note">
          Priced at {formatEther(pricing.manaWei)} MANA {"\u{b7}"} charged in credits at the MANA/USD rate
        </div>
      ) : null}
    </>
  );
}

function Details({ review }: { review: CreditsReview }) {
  const { purchase, pricing } = review;
  const { asset, price } = purchase;
  const rows: Array<[string, string]> = [
    [asset.kind === "collection_item" ? "Collection" : "Token contract", asset.contractAddress],
    [asset.kind === "collection_item" ? "Item id" : "Token id", asset.kind === "collection_item" ? asset.itemId : asset.tokenId],
    ["Delivered to", purchase.recipient],
    ...(purchase.seller ? ([["Listed by", purchase.seller]] as Array<[string, string]>) : []),
    ...(purchase.paymentBeneficiary ? ([["Payment goes to", purchase.paymentBeneficiary]] as Array<[string, string]>) : []),
    price.kind === "usd_pegged"
      ? ["Signed price (USD wei, 1e18 = $1)", price.usdWei.toString()]
      : ["Signed price (MANA)", `${formatEther(price.manaWei)} MANA`],
    ...(pricing.kind === "converted"
      ? ([["MANA/USD rate the charge was checked at", `1 MANA = ${formatUnits(pricing.rate.rate, pricing.rate.decimals)} USD`]] as Array<
          [string, string]
        >)
      : []),
    ["Most the credit may pay (MANA, not credits)", `${formatEther(purchase.maxCreditedValueWei)} MANA`],
    ["Credits contract", purchase.creditsManagerAddress],
    [purchase.via === "collection_store" ? "Collection store contract" : "Marketplace contract", purchase.settlementAddress],
    ["Payment token", purchase.paymentTokenAddress],
    ["Authorization expires", formatTimestamp(purchase.expiresAt)],
    ...(purchase.tradeExpiresAt !== null ? ([["Listing expires", formatTimestamp(purchase.tradeExpiresAt)]] as Array<[string, string]>) : []),
    ["Credit valid until", formatTimestamp(purchase.creditExpiresAt)],
    ["Network", chainName(review.chainId)],
  ];
  return (
    <details className={styles.details} data-testid="credits-purchase-details">
      <summary className={styles.detailsSummary}>Technical details</summary>
      <dl className={styles.detailsList}>
        {rows.map(([name, value]) => (
          <div key={name} className={styles.detailsRow}>
            <dt className={styles.factLabel}>{name}</dt>
            <dd className={styles.factValue}>{value}</dd>
          </div>
        ))}
      </dl>
    </details>
  );
}

/**
 * What is signed, in view rather than folded away: the call, the contract it is signed for, the contract the purchase
 * settles through, and the chain. The item, the price and the recipient are above.
 */
function SignedCall({ review }: { review: CreditsReview }) {
  const { purchase } = review;
  const store = purchase.via === "collection_store";
  const rows: Array<[string, string]> = [
    ["Function", `useCredits \u{2192} ${store ? "buy" : "accept"}`],
    ["Contract", `Decentraland Credits ${purchase.creditsManagerAddress}`],
    ["Settles through", `${store ? "Collection store" : "Marketplace"} ${purchase.settlementAddress}`],
    ["Network", chainName(review.chainId)],
  ];
  return (
    <dl className={`${styles.facts} ${styles.factsCall}`} data-testid="signed-call" aria-label="What you sign">
      {rows.map(([name, value]) => (
        <div key={name} className={styles.fact}>
          <dt className={`${styles.factLabel} ${styles.factLabelCall}`}>{name}</dt>
          <dd className={styles.factValue}>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

type CreditsPurchaseCardProps = {
  review: CreditsReview;
  code: number;
  remaining: string | null;
  mustValidate: boolean;
  acknowledged: boolean;
  onAcknowledged: (checked: boolean) => void;
  callbackAcknowledged: boolean;
  onCallbackAcknowledged: (checked: boolean) => void;
  error: string | null;
  isSigning: boolean;
  blocked: boolean;
  onApprove: () => void;
  onDeny: () => void;
};

/** "Confirm your purchase": what is bought, what it costs in credits, where it goes, and one decision. */
export function CreditsPurchaseCard(props: CreditsPurchaseCardProps) {
  const { review, isSigning } = props;
  const asksCallbackConsent = !isSigning && review.callbackAddresses.length > 0;
  return (
    <div className={styles.card}>
      <h2 className={styles.title} data-testid="credits-purchase-title">
        {isSigning ? "Confirming your purchase" : "Confirm your purchase"}
      </h2>
      <Item review={review} />
      <p className={`${styles.label} ${styles.priceLabel}`}>Price</p>
      <Price pricing={review.pricing} />
      <p className={`${styles.label} ${styles.priceLabel} ${styles.quantity}`}>Quantity 1</p>
      <p className={`${styles.text} ${styles.small} ${styles.recipientLine}`} data-testid="credits-purchase-recipient">
        Delivered to your account <span className={`${styles.chip} ${styles.chipWrap}`}>{review.purchase.recipient}</span>
      </p>
      <SignedCall review={review} />
      <Details review={review} />

      <VerificationCode code={props.code} />
      {props.mustValidate ? <CodeAcknowledgment checked={props.acknowledged} onChange={props.onAcknowledged} /> : null}
      {asksCallbackConsent ? (
        <>
          <div className={styles.warning} role="alert" data-testid="callback-code-warning">
            {CALLBACK_CODE_NOTICE}
          </div>
          <Acknowledgment
            label="I understand that code deployed after this review could change what this call does, and I accept this risk."
            checked={props.callbackAcknowledged}
            onChange={props.onCallbackAcknowledged}
          />
        </>
      ) : null}
      {props.remaining ? <p className={`${styles.text} ${styles.small}`}>Expires in {props.remaining}</p> : null}
      {props.error ? (
        <p className={`${styles.text} ${styles.error}`} role="alert">
          {props.error}
        </p>
      ) : null}
      <div className={styles.actions}>
        <Button size="lg" onClick={props.onApprove} disabled={props.blocked}>
          {isSigning ? "Processing authorization\u{2026}" : "Confirm purchase"}
        </Button>
        <Button variant="text" size="lg" onClick={props.onDeny} disabled={isSigning}>
          Cancel
        </Button>
      </div>
      <ApprovalFooter />
    </div>
  );
}

const SIGNED: Readonly<Record<SignatureDelivery, { title: string; description: string }>> = {
  delivering: { title: "Signature created", description: "Sending it back to Decentraland\u{2026}" },
  delivered: {
    title: "Signature sent",
    description:
      "Your signature was sent back to Decentraland. Go back to the app to see whether the purchase goes through \u{2014} this page can't tell you.",
  },
  failed: {
    title: "Signature not delivered",
    description:
      "Your signature was created, but Decentraland couldn't be reached to receive it. Go back to the app and check there before approving anything again.",
  },
};

/** How a purchase review ended: a signature handed back (never a settled purchase), or nothing signed. */
export function CreditsPurchaseOutcome({
  review,
  outcome,
  delivery = "delivering",
}: {
  review: CreditsReview;
  outcome: "signed" | "cancelled";
  delivery?: SignatureDelivery;
}) {
  const signed = outcome === "signed";
  const copy = signed ? SIGNED[delivery] : { title: "Purchase canceled", description: "Nothing was signed and no credits were spent." };
  return (
    <div className={styles.card}>
      <h2 className={styles.title} data-testid="credits-purchase-outcome-title">
        {copy.title}
      </h2>
      <p className={styles.text} data-testid="credits-purchase-outcome-description">
        {copy.description}
      </p>
      <Item review={review} />
      <p className={`${styles.label} ${styles.priceLabel}`}>{signed ? "Authorized for" : "Would have cost"}</p>
      <Price pricing={review.pricing} note={false} />
    </div>
  );
}
