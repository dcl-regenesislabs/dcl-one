// from: auth@e081cc6:src/components/Pages/RequestPage/Views/CreditsPurchase (CreditsPurchaseView, CreditsPurchaseItem,
//       CreditsPurchasePrice, CreditsPurchaseDetails, CreditsPurchaseOutcomeView), src/modules/translations/en.json
//       (`credits_purchase.*`, `request.transaction_dialog.callback_code_notice`). decentraland/auth is Apache-2.0.
// The credits purchase screens. Every fact on them comes out of the signed bytes or the verified charge; the item's name
// and picture only name it. Approving signs and hands the signature back to the app, which submits it: the outcome
// screen never says the purchase went through, since this page can't know.
import { formatEther, formatUnits } from "viem";

import type { CreditsPricing, CreditsReview } from "./auth-credits-review";
import {
  ackRow,
  brandFooter,
  button,
  card,
  chip,
  codeBox,
  codeDigits,
  codeLabel,
  denyButton,
  subtle,
  warningBox,
} from "./auth-request-styles";

/** Where a signature that exists stands: being handed back, handed back, or never received by the app. */
export type SignatureDelivery = "delivering" | "delivered" | "failed";

const CALLBACK_CODE_NOTICE =
  "An address used by this call has no contract code now. Code could be deployed there before the call executes, and that code could make the call do more than these details say.";
const CHAIN_NAMES: Readonly<Record<number, string>> = { 137: "Polygon", 80002: "Polygon Amoy" };

const label = { ...subtle, fontSize: 12, letterSpacing: 1, textTransform: "uppercase" as const, margin: "16px 0 4px" };
const mono = { ...chip, display: "inline-block", wordBreak: "break-all" as const, whiteSpace: "normal" as const };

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
      {review.item?.imageUrl ? (
        <img
          src={review.item.imageUrl}
          alt={name}
          style={{ width: 120, height: 120, objectFit: "cover", borderRadius: 12, background: "#24202d", marginTop: 8 }}
        />
      ) : null}
      <div style={{ fontWeight: 600, marginTop: 8 }} data-testid="credits-purchase-item-name">
        {name}
      </div>
      {review.item ? (
        <span style={{ ...chip, textTransform: "capitalize" }}>{review.item.rarity}</span>
      ) : (
        <div style={{ ...subtle, fontSize: 12, wordBreak: "break-all" }} data-testid="credits-purchase-item-identifiers">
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
      <div style={{ fontSize: 28, fontWeight: 700 }} data-testid="credits-purchase-price" data-pricing={pricing.kind}>
        {pricing.credits.toString()} credits
      </div>
      {pricing.kind === "converted" && note ? (
        <div style={{ ...subtle, fontSize: 13 }} data-testid="credits-purchase-price-note">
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
    ["Network", CHAIN_NAMES[review.chainId] ?? `chain ${review.chainId}`],
  ];
  return (
    <details style={{ textAlign: "left", marginTop: 16 }} data-testid="credits-purchase-details">
      <summary style={{ ...subtle, fontSize: 13, cursor: "pointer" }}>Technical details</summary>
      <dl style={{ margin: "8px 0 0", fontSize: 12 }}>
        {rows.map(([name, value]) => (
          <div key={name} style={{ marginBottom: 6 }}>
            <dt style={{ ...subtle, fontSize: 12 }}>{name}</dt>
            <dd style={{ margin: 0, wordBreak: "break-all", color: "#fcfcfc" }}>{value}</dd>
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
    ["Network", CHAIN_NAMES[review.chainId] ?? `chain ${review.chainId}`],
  ];
  return (
    <dl style={{ margin: "12px 0 0", fontSize: 12, textAlign: "left" }} data-testid="signed-call" aria-label="What you sign">
      {rows.map(([name, value]) => (
        <div key={name} style={{ display: "flex", gap: 8, marginBottom: 3 }}>
          <dt style={{ ...subtle, fontSize: 12, minWidth: 100 }}>{name}</dt>
          <dd style={{ margin: 0, wordBreak: "break-all", color: "#fcfcfc" }}>{value}</dd>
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
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }} data-testid="credits-purchase-title">
        {isSigning ? "Confirming your purchase" : "Confirm your purchase"}
      </h2>
      <Item review={review} />
      <p style={label}>Price</p>
      <Price pricing={review.pricing} />
      <p style={{ ...label, marginTop: 10 }}>Quantity 1</p>
      <p style={{ ...subtle, fontSize: 13, margin: "8px 0 0" }} data-testid="credits-purchase-recipient">
        Delivered to your account <span style={mono}>{review.purchase.recipient}</span>
      </p>
      <SignedCall review={review} />
      <Details review={review} />

      <div style={codeBox}>
        <div style={codeDigits}>{String(props.code).padStart(2, "0")}</div>
        <div style={codeLabel}>Verification code</div>
      </div>
      <p style={{ ...subtle, fontSize: 14, marginTop: 0 }}>
        Only continue if this code matches the one shown on your device. If it doesn't, close this tab {"\u{2014}"}{" "}
        someone may be trying to trick you.
      </p>
      {props.mustValidate ? (
        <label style={ackRow}>
          <input
            type="checkbox"
            checked={props.acknowledged}
            onChange={(event) => props.onAcknowledged(event.target.checked)}
            style={{ marginTop: 3 }}
          />
          <span>I confirm the code above matches the one shown on my device.</span>
        </label>
      ) : null}
      {asksCallbackConsent ? (
        <>
          <div style={warningBox} role="alert" data-testid="callback-code-warning">
            {CALLBACK_CODE_NOTICE}
          </div>
          <label style={ackRow}>
            <input
              type="checkbox"
              checked={props.callbackAcknowledged}
              onChange={(event) => props.onCallbackAcknowledged(event.target.checked)}
              style={{ marginTop: 3 }}
            />
            <span>I understand that code deployed after this review could change what this call does, and I accept this risk.</span>
          </label>
        </>
      ) : null}
      {props.remaining ? <p style={{ ...subtle, fontSize: 13 }}>Expires in {props.remaining}</p> : null}
      {props.error ? (
        <p style={{ ...subtle, color: "#ff5c77", marginTop: 12 }} role="alert">
          {props.error}
        </p>
      ) : null}
      <button style={button} onClick={props.onApprove} disabled={props.blocked}>
        {isSigning ? "Processing authorization\u{2026}" : "Confirm purchase"}
      </button>
      <button style={denyButton} onClick={props.onDeny} disabled={isSigning}>
        Cancel
      </button>
      <p style={brandFooter}>
        This page approves a single request from a Decentraland app. Your wallet key never leaves your wallet.
      </p>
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
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }} data-testid="credits-purchase-outcome-title">
        {copy.title}
      </h2>
      <p style={subtle} data-testid="credits-purchase-outcome-description">
        {copy.description}
      </p>
      <Item review={review} />
      <p style={label}>{signed ? "Authorized for" : "Would have cost"}</p>
      <Price pricing={review.pricing} note={false} />
    </div>
  );
}
