export type CreditLineRequest = {
  /** The line's whole quoted price: the node refuses a price that is not its own quote. */
  usdPriceCents: number;
  tradeId?: string;
  contractAddress?: string;
  itemId?: string;
  name?: string;
  /**
   * The part of the price paid with Credits (whole credits below `usdPriceCents`); the buyer's MANA pays the rest in the
   * same call. Only on a request of one line of one unit, never on a NAME.
   */
  creditsCents?: number;
  source?: "website" | "client";
};

export type AuthorizedCredit = {
  id: string;
  amount: string;
  availableAmount: string;
  expiresAt: number;
  signature: string;
  contract: string;
};

export type CreditAuthorization = {
  credit: AuthorizedCredit;
  maxCreditedValue: string;
  usdCents: number;
  oracleRate: string;
};

/**
 * One credit for a settlement group. `operationId` (a UUID the caller keeps before posting) names the purchase: the node
 * then keys the authorization by the signer and that id, so the same request posted again replays the same credit, and the
 * same id with other lines is refused (`operation_reused`). Absent, the node keys it by the signed request as before.
 */
export type CreditBatchRequest = { items: CreditLineRequest[]; source?: "website" | "client"; operationId?: string };

/** One line's credit (the line itself is the body), and the purchase it names, as on a batch (`CreditBatchRequest`). */
export type CreditAuthorizeRequest = CreditLineRequest & { operationId?: string };

export type CreditBatchLine = {
  usdCents: number;
  tradeId?: string;
  contractAddress?: string;
  itemId?: string;
  name?: string;
};

export type CreditBatchAuthorization = CreditAuthorization & { lines: CreditBatchLine[] };

export type CancelCreditsRequest = { salts: string[] };
export type CancelCreditsResult = { released: number; retired: number; spendableAtSeconds: number | null };

export type CreditSubmissionRequest = { salts: string[]; txHash: string };
export type CreditSubmissionResult = { recorded: number };

export type PackOrderRequest = { packId: string; timezone?: string; source?: string };
export type PackOrderCreated = { orderId: string; url: string };
export type PackOrderStatus =
  | { status: "processing" }
  | { status: "failed"; error: string }
  | { status: "credited"; creditsGranted: number; newBalance: number };
