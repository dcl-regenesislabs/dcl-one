// Keep the native dialog's focus and scroll contract covered in a real browser.
import { useEffect, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { Link, MemoryRouter, useLocation } from "react-router";
import { ShopCartDrawer, ShopCatalogueCreditsAmount, ShopGlyph } from "@dcl/one-ui";
import { createCartDrawer } from "@shop/cart/drawer";
import "@dcl/one-ui/foundations/colors/colors.css";

const drawer = createCartDrawer();
Object.assign(window, { cartDrawer: drawer });

function Fixture() {
  const { open, justAdded } = useSyncExternalStore(drawer.subscribe, drawer.getSnapshot);
  const { pathname } = useLocation();
  useEffect(() => {
    if (pathname === "/shop/cart") drawer.close();
  }, [pathname]);
  return (
    <>
      <div style={{ height: 1500 }} />
      <button type="button" id="opener" onClick={() => drawer.open()}>
        Cart
      </button>
      <div style={{ height: 3000 }} />
      <ShopCartDrawer
        open={open}
        justAdded={justAdded}
        getContents={() => ({
          count: 1,
          lines: [{ id: "hat", name: "Rainbow Hat", quantity: 1, price: 12, flap: null, remove: () => undefined }],
          total: 12,
        })}
        credits={(amount, className, coinClassName, testId) => <ShopCatalogueCreditsAmount credits={amount} className={className} coinClassName={coinClassName} testId={testId} />}
        cartHref="/shop/cart"
        itemsHref="/shop/items"
        onCartPage={pathname === "/shop/cart"}
        Link={Link}
        icons={{ close: <ShopGlyph name="close" size={18} />, remove: <ShopGlyph name="trash" size={24} /> }}
        emptyArt=""
        close={() => drawer.close()}
      />
    </>
  );
}

createRoot(document.getElementById("root")!).render(
  <MemoryRouter initialEntries={["/shop/items"]}>
    <Fixture />
  </MemoryRouter>,
);
