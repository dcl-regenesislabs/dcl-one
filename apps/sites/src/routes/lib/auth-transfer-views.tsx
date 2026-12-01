// from: auth@e081cc6:src/components/Pages/RequestPage/Views/TransferView (TransferConfirmView, TransferCompletedView,
//       TransferCanceledView), src/modules/translations/en.json (`transfer.*`). decentraland/auth is Apache-2.0.
// The tip and gift screens. They name the recipient by address (a display name is not an identity: an unclaimed one reads
// the same from any account whose address ends alike), and say what leaves the account. The verification code stays.
import type { ReactNode } from "react";

import { useProfileIdentity } from "@/data/lib/auth/use-profile-name";
import { formatUntrustedLabel } from "@/data/lib/auth/untrusted-label";

import type { PlaceLocation, TransferReview } from "./auth-transfer";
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
} from "./auth-request-styles";

const EXPLORERS: Readonly<Record<number, { name: string; url: string }>> = {
  137: { name: "Polygonscan", url: "https://polygonscan.com/address/" },
  80002: { name: "Polygonscan", url: "https://amoy.polygonscan.com/address/" },
};

const CHAIN_NAMES: Readonly<Record<number, string>> = { 137: "Polygon", 80002: "Polygon Amoy" };

const PLACE_NOT_VERIFIED =
  "This account deployed the place shown above. Decentraland can't tell whether it's the place that asked you to pay \u{2014} check the location against where you are.";

const label = { ...subtle, fontSize: 12, letterSpacing: 1, textTransform: "uppercase" as const, margin: "18px 0 8px" };
const picture = { width: 160, height: 160, objectFit: "cover" as const, borderRadius: 12, background: "#24202d" };
const mono = { ...chip, display: "inline-block", wordBreak: "break-all" as const, whiteSpace: "normal" as const };

export function tipAmount(review: Extract<TransferReview, { kind: "tip" }>): string {
  return `${review.amount} MANA`;
}

function locationText(location: PlaceLocation): string {
  return location.kind === "world" ? `World ${location.name}` : `Genesis City ${location.position}`;
}

/** The recipient: their profile's name and face when there is one, and always the full address the transfer goes to. */
export function Recipient({ address, chainId, explorerLink = false }: { address: string; chainId: number; explorerLink?: boolean }) {
  const profile = useProfileIdentity(address, true);
  const name = formatUntrustedLabel(profile.name);
  const explorer = explorerLink ? EXPLORERS[chainId] : undefined;
  return (
    <div style={{ margin: "10px 0 4px" }}>
      {profile.avatarUrl ? (
        <img
          src={profile.avatarUrl}
          alt=""
          width={56}
          height={56}
          style={{ borderRadius: "50%", background: profile.avatarColor || "#24202d" }}
        />
      ) : null}
      {name ? <div style={{ fontWeight: 600, fontSize: 18, marginTop: 6 }}>{name}</div> : null}
      <div style={{ marginTop: 6 }}>
        <span style={mono} data-testid="transfer-recipient">
          {address}
        </span>
      </div>
      {explorer ? (
        <a
          href={`${explorer.url}${address}`}
          target="_blank"
          rel="noopener noreferrer"
          style={{ ...subtle, fontSize: 13, color: "#c8b8ff", display: "inline-block", marginTop: 8 }}
        >
          View recipient on {explorer.name}
        </a>
      ) : null}
    </div>
  );
}

function What({ review }: { review: TransferReview }) {
  if (review.kind === "tip") {
    const place = review.place;
    return (
      <>
        <p style={label}>Creator of</p>
        {place?.imageUrl ? <img src={place.imageUrl} alt={place.name} style={picture} /> : null}
        <div style={{ fontWeight: 600, marginTop: 8 }}>{place?.name ?? "Unknown place"}</div>
        {place ? (
          <div data-testid="place-details" style={{ ...subtle, fontSize: 13 }}>
            <div data-testid="place-location">{locationText(place.location)}</div>
            <p style={{ margin: "6px 0 0" }}>{PLACE_NOT_VERIFIED}</p>
          </div>
        ) : null}
      </>
    );
  }
  const name = review.name || `NFT #${review.tokenId}`;
  return (
    <>
      {review.imageUrl ? <img src={review.imageUrl} alt={name} style={{ ...picture, marginTop: 14 }} /> : null}
      <div style={{ fontWeight: 600, marginTop: 8 }}>{name}</div>
      <div style={{ marginTop: 6 }}>
        <span style={{ ...chip, textTransform: "capitalize" }}>{review.rarity}</span>
      </div>
    </>
  );
}

type TransferConfirmProps = {
  review: TransferReview;
  code: number;
  remaining: string | null;
  mustValidate: boolean;
  acknowledged: boolean;
  onAcknowledged: (checked: boolean) => void;
  error: string | null;
  isSigning: boolean;
  blocked: boolean;
  onApprove: () => void;
  onDeny: () => void;
};

/** What is signed, row by row: the function, the contract, who receives what, the chain and who pays the fee. */
function SignedFacts({ review }: { review: TransferReview }) {
  return (
    <dl style={{ margin: "14px 0 0", fontSize: 12, textAlign: "left" }} data-testid="relayed-facts" aria-label="What you sign">
      {review.facts.map((fact) => (
        <div key={fact.label} style={{ display: "flex", gap: 8, marginBottom: 3 }}>
          <dt style={{ ...subtle, fontSize: 12, minWidth: 88 }}>{fact.label}</dt>
          <dd style={{ margin: 0, wordBreak: "break-all", color: "#fcfcfc" }}>{fact.value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Confirm a tip or a gift: the screen that stands in for the payload of exactly such a call. */
export function TransferConfirmCard(props: TransferConfirmProps) {
  const { review, isSigning } = props;
  const isTip = review.kind === "tip";
  const title = isTip
    ? `${isSigning ? "Sending" : "Confirm"} ${tipAmount(review)} Tip for`
    : isSigning
      ? "Sending Gift to"
      : "Confirm Gift for";
  return (
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }}>{title}</h2>
      <Recipient address={review.recipient} chainId={review.chainId} explorerLink={!isTip && !isSigning} />
      <What review={review} />
      <SignedFacts review={review} />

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

      {!isTip && !isSigning ? (
        <p style={{ ...subtle, fontSize: 14 }} role="note">
          Gifting an item cannot be undone.
        </p>
      ) : null}
      <p style={{ ...subtle, fontSize: 13 }}>
        Decentraland sends it on {CHAIN_NAMES[review.chainId] ?? `chain ${review.chainId}`} and pays the network fee: you
        sign a message, not a transaction.
      </p>
      {props.remaining ? <p style={{ ...subtle, fontSize: 13 }}>Expires in {props.remaining}</p> : null}

      {props.error ? (
        <p style={{ ...subtle, color: "#ff5c77", marginTop: 12 }} role="alert">
          {props.error}
        </p>
      ) : null}

      <button style={button} onClick={props.onApprove} disabled={props.blocked}>
        {isSigning ? "Processing authorization\u{2026}" : "Confirm & send"}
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

/** How a tip or a gift ended: sent, or cancelled before anything was signed. */
export function TransferOutcome({ review, outcome }: { review: TransferReview; outcome: "sent" | "cancelled" }) {
  const isTip = review.kind === "tip";
  let title: string;
  let lead: ReactNode = null;
  if (outcome === "sent") {
    title = isTip ? `Success! ${tipAmount(review)} tip sent to` : "Gift sent to";
  } else {
    title = isTip ? `${tipAmount(review)} Tip Cancelled` : "Gift Canceled";
    lead = <p style={subtle}>{isTip ? "Your tip wasn't delivered to" : "Your gift wasn't delivered to"}</p>;
  }
  return (
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }}>{title}</h2>
      {lead}
      <Recipient address={review.recipient} chainId={review.chainId} />
      <What review={review} />
      <p style={{ ...subtle, marginTop: 18 }}>You can close this tab and return to the Decentraland app.</p>
    </div>
  );
}
