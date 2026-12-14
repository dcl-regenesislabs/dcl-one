import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/inter.css";
import "../creators/styles/index.css";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Link, MemoryRouter } from "react-router";
import { CurrencyTips, ShopCartDrawer, ShopCatalogueCreditsAmount, ShopCatalogueManaAmount, ShopGlyph } from "@dcl/one-ui";
import type { ManaWei } from "@shop/model/money";
import type { SaleableCollection } from "@/data/lib/creators/saleableCollection";
import { DialogButton, DialogHead, DialogShell, useDialog } from "./checkout/components/CheckoutDialog";
import { Modal } from "../creators/components/Modal";
import { CreatorSaleModal } from "../creators/components/CollectionDetailPage/CreatorSaleModal/CreatorSaleModal";
import { CurrencyIcon } from "../creators/components/CollectionDetailPage/CreatorSaleModal/CurrencyIcon";
import { makeSession, Providers } from "../creators/components/CollectionDetailPage/SellItemFlow/testUtils";

// The overlays that draw currency marks outside the shared Modal, each the real one with its real marks, under the
// Sites' provider on a test build's chains: the checkout shell (`checkout`, `busy=1` while a purchase runs), the
// Creators modal (`creators`, `locked=1` while a submit runs), the Creators sale dialog's own shell (`sale`) and the
// cart drawer (`drawer`, a modal <dialog>; `lines=2` gives it two removable lines, `lines=mint` one with a stepper). The state the test saves in sessionStorage (`fixture`) picks one; the page
// writes it on <html> once drawn, and `data-closed` once the overlay asked to close. No request leaves the page: each
// is refused and kept in `window.requests`.
document.body.style.margin = "0";
const state = sessionStorage.getItem("fixture") ?? "";
const options = new URLSearchParams(state);
const overlay = options.get("overlay") ?? "checkout";
const MANA = (3n * 10n ** 18n) as ManaWei;

const requests: string[] = [];
Object.assign(window, { requests });
window.fetch = (input: RequestInfo | URL) => {
  requests.push(String(input instanceof Request ? input.url : input));
  return Promise.reject(new Error("no network in this fixture"));
};

const closed = () => {
  document.documentElement.dataset.closed = String(Number(document.documentElement.dataset.closed ?? 0) + 1);
};

function Checkout() {
  const busy = options.get("busy") === "1";
  const [open, setOpen] = useState(true);
  const [paid, setPaid] = useState(0);
  const close = () => {
    closed();
    if (!busy) setOpen(false);
  };
  if (!open) return null;
  return <CheckoutCard busy={busy} onClose={close} paid={paid} onPay={() => setPaid((n) => n + 1)} />;
}

function CheckoutCard({ busy, onClose, paid, onPay }: { busy: boolean; onClose(): void; paid: number; onPay(): void }) {
  const dialog = useDialog(busy, onClose);
  return (
    <DialogShell dialog={dialog} label="Buy" testId="checkout" busy={busy} onClose={onClose}>
      <DialogHead title="Buy" balance={{ credits: 1250 }} busy={busy} onClose={onClose} testId="checkout-head" />
      <p data-testid="checkout-price" style={{ margin: "16px 0" }}>
        <ShopCatalogueManaAmount wei={MANA} network="polygon" size="md" />
      </p>
      <DialogButton variant="gradient" onClick={onPay} data-testid="checkout-pay" data-paid={paid}>
        Pay
      </DialogButton>
    </DialogShell>
  );
}

function CreatorsModal() {
  const locked = options.get("locked") === "1";
  const [open, setOpen] = useState(true);
  const [pressed, setPressed] = useState(0);
  if (!open) return null;
  return (
    <Modal
      title="Discount"
      closeDisabled={locked}
      onClose={() => {
        closed();
        setOpen(false);
      }}
      testId="creators-modal"
    >
      <p data-testid="creators-price">
        <CurrencyIcon size={16} /> 100
      </p>
      <button type="button" data-testid="creators-action" data-pressed={pressed} onClick={() => setPressed((n) => n + 1)}>
        Apply
      </button>
    </Modal>
  );
}

const collection: SaleableCollection = {
  contractAddress: "0x" + "aa".repeat(20),
  collectionId: "c1",
  itemCount: 1,
  name: "Galaxy Drip",
  listedCount: 1,
  items: [{ key: "k1", name: "Galaxy Hat", thumbnail: "", priceCredits: 100, state: "discounted", remainingSupply: 9 }],
};

function Sale() {
  const [open, setOpen] = useState(true);
  if (!open) return null;
  return (
    <Providers>
      <CreatorSaleModal
        session={makeSession("web3")}
        collection={collection}
        onSubmit={() => new Promise(() => {})}
        onUnconfirmed={() => {}}
        onClose={() => {
          closed();
          setOpen(false);
        }}
      />
    </Providers>
  );
}

// Two lines with `lines=2`, each removable, as the cart has them; one fixed line otherwise.
const LINES = [
  { id: "shoe", name: "Shoe", quantity: 1, price: 5, flap: null },
  { id: "hat", name: "Rainbow Hat", quantity: 1, price: 12, flap: null },
];

// With `lines=mint`, one primary mint whose copies step between 1 and its stock (`qty`, 2 by default; `cap`, 3).
const MINT = { id: "mint", name: "Mint Cap", price: 7, flap: null };

function Drawer() {
  const [open, setOpen] = useState(true);
  const mint = options.get("lines") === "mint";
  const [ids, setIds] = useState(mint ? ["mint"] : options.get("lines") === "2" ? ["shoe", "hat"] : ["hat"]);
  const cap = Number(options.get("cap") ?? 3);
  const [quantity, setQuantity] = useState(Number(options.get("qty") ?? 2));
  const lines = [
    ...LINES.filter((line) => ids.includes(line.id)).map((line) => ({
      ...line,
      remove: () => setIds((current) => current.filter((id) => id !== line.id)),
    })),
    ...(mint && ids.includes(MINT.id)
      ? [
          {
            ...MINT,
            quantity,
            price: MINT.price * quantity,
            stepper: {
              atStockCap: quantity >= cap,
              increase: () => setQuantity((n) => Math.min(cap, n + 1)),
              decrease: () => setQuantity((n) => Math.max(1, n - 1)),
            },
            remove: () => setIds([]),
          },
        ]
      : []),
  ];
  return (
    <MemoryRouter initialEntries={["/shop/items"]}>
      <ShopCartDrawer
        open={open}
        justAdded={0}
        getContents={() => ({
          count: lines.length,
          lines,
          total: lines.reduce((sum, line) => sum + line.price, 0),
        })}
        // As the Sites' drawer draws its amounts (CartDrawer.tsx).
        credits={(amount, className, coinClassName, testId) => (
          <ShopCatalogueCreditsAmount credits={amount} className={className} coinClassName={coinClassName} testId={testId} />
        )}
        cartHref="/shop/cart"
        itemsHref="/shop/items"
        onCartPage={false}
        Link={Link}
        icons={{ close: <ShopGlyph name="close" size={18} />, remove: <ShopGlyph name="trash" size={24} /> }}
        emptyArt=""
        close={() => {
          closed();
          setOpen(false);
        }}
      />
    </MemoryRouter>
  );
}

const OVERLAYS = { checkout: Checkout, creators: CreatorsModal, sale: Sale, drawer: Drawer } as const;

function Fixture() {
  const Overlay = OVERLAYS[overlay as keyof typeof OVERLAYS];
  useEffect(() => {
    document.documentElement.dataset.fixture = state;
  }, []);
  return (
    <CurrencyTips on chains={{ ethereum: 11155111, polygon: 80002 }}>
      <main data-creators style={{ padding: 24 }}>
        <button type="button" data-testid="opener">
          Page
        </button>
      </main>
      <Overlay />
    </CurrencyTips>
  );
}

createRoot(document.getElementById("root")!).render(<Fixture />);
