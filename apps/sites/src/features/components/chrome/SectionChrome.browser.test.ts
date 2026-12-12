// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../test-utils/browser/harness";

const page = browserPage("/src/features/components/chrome/sectionChrome.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

type Paint = { image: string; color: string; bar: string; transition: string };

// Which of two equally specific sheets wins depends on load order, and a client navigation changes that order.
async function paint(width: number, { section, sectionSheet, scrolled }: { section: boolean; sectionSheet: "first" | "last"; scrolled: boolean }) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until("typeof window.renderPage === 'function'");
  await page.evaluate(`window.renderPage(${section})`);
  await page.until("document.querySelector('[data-site-layout] header')");
  await page.evaluate(`(() => {
    const sheet = document.querySelector('style[data-vite-dev-id*="SectionSubnav.module.css"]');
    if (${sectionSheet === "first"}) document.head.prepend(sheet); else document.head.append(sheet);
    window.scrollTo(0, ${scrolled ? 400 : 0});
    window.dispatchEvent(new Event("scroll"));
  })()`);
  await page.until("true");
  await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished))");
  return page.evaluate<Paint>(`(() => {
    const layout = getComputedStyle(document.querySelector("[data-site-layout]"));
    const bar = getComputedStyle(document.querySelector("[data-site-layout] header"), "::before");
    return { image: layout.backgroundImage, color: layout.backgroundColor, bar: bar.backgroundColor, transition: bar.transitionDuration };
  })()`);
}

type Subnav = {
  roots: string[];
  position: string;
  bar: { blur: string; background: string; border: string };
  layer: { blur: string; background: string; border: string; inset: string; z: string; events: string; transition: string };
};

// A sub nav with a blurred menu inside it, under a caller's own sticky class whose sheet loads before or after the
// sub nav's own.
async function subnav(width: number, { scrolled, callerSheet }: { scrolled: boolean; callerSheet: "first" | "last" }) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until("typeof window.renderPage === 'function'");
  await page.evaluate(`(() => {
    const caller = document.createElement("style");
    caller.textContent = ".caller { position: sticky; top: 0; z-index: 10; }";
    document.head.${callerSheet === "first" ? "prepend" : "append"}(caller);
    window.renderPage(true, { menu: true, className: "caller" });
  })()`);
  await page.until("document.querySelector('[data-menu]')");
  await page.evaluate(`(() => {
    window.scrollTo(0, ${scrolled ? 400 : 0});
    window.dispatchEvent(new Event("scroll"));
  })()`);
  await page.until("true");
  await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished))");
  return page.evaluate<Subnav>(`(() => {
    const nav = document.querySelector("[data-section-subnav]");
    const own = getComputedStyle(nav), layer = getComputedStyle(nav, "::before");
    const roots = [];
    for (let e = document.querySelector("[data-menu]").parentElement; e && e !== document.documentElement; e = e.parentElement) {
      const s = getComputedStyle(e);
      if (s.backdropFilter !== "none" || s.filter !== "none" || Number(s.opacity) < 1 || s.maskImage !== "none" || s.clipPath !== "none" || s.mixBlendMode !== "normal") roots.push(e.tagName.toLowerCase() + "." + String(e.className));
    }
    return {
      roots,
      position: own.position,
      bar: { blur: own.backdropFilter, background: own.backgroundColor, border: own.borderBottom },
      layer: {
        blur: layer.backdropFilter,
        background: layer.backgroundColor,
        border: layer.borderBottom,
        inset: layer.inset,
        z: layer.zIndex,
        events: layer.pointerEvents,
        transition: layer.transitionDuration,
      },
    };
  })()`);
}

describe.each([1440, 900, 390])("at %ipx", (width) => {
  it.each(["first", "last"] as const)("paints the violet field under a section sub nav whose sheet loads %s", async (sectionSheet) => {
    const top = await paint(width, { section: true, sectionSheet, scrolled: false });
    expect(top.image).toMatch(/^radial-gradient\(/);
    expect(top.color).toBe("rgb(50, 19, 76)");
  }, 30_000);

  it("keeps the bar's light scrim at the top and deepens it once the page scrolls", async () => {
    const top = await paint(width, { section: true, sectionSheet: "last", scrolled: false });
    const scrolled = await paint(width, { section: true, sectionSheet: "last", scrolled: true });
    expect(top.bar).toBe("rgba(22, 21, 24, 0.4)");
    expect(scrolled.bar).toBe("rgba(22, 21, 24, 0.8)");
    expect(top.transition).toBe("0.25s");
  }, 30_000);

  it("lets a menu inside the section sub nav blur the page under it: the sub nav's wash and blur sit on a layer behind it", async () => {
    const top = await subnav(width, { scrolled: false, callerSheet: "last" });
    const scrolled = await subnav(width, { scrolled: true, callerSheet: "first" });
    // Nothing from the menu up to the page cuts its backdrop short (a backdrop-filter, filter, opacity, mask, clip-path or
    // blend there would make it blur only that element's content).
    expect(top.roots).toEqual([]);
    // The layer paints over the bar's own border, so it draws the border itself and the bar's keeps only its height.
    expect(top.bar).toEqual({ blur: "none", background: "rgba(0, 0, 0, 0)", border: "1px solid rgba(0, 0, 0, 0)" });
    expect(top.layer).toEqual({
      blur: "blur(12px)",
      background: "rgba(0, 0, 0, 0.2)",
      border: "1px solid rgba(255, 255, 255, 0.3)",
      inset: "0px 0px -1px",
      z: "-1",
      events: "none",
      transition: "0.25s",
    });
    expect(scrolled.layer.background).toBe("rgba(0, 0, 0, 0.6)");
    // The layer's box gives way to the caller's own position, whichever sheet loads last.
    expect([top.position, scrolled.position]).toEqual(["sticky", "sticky"]);
  }, 30_000);

  it("leaves a page without a section sub nav on the dark page and its own bar", async () => {
    const plain = await paint(width, { section: false, sectionSheet: "last", scrolled: true });
    expect(plain.image).toBe("none");
    expect(plain.color).toBe("rgb(22, 21, 24)");
    expect(plain.bar).toBe(width < 992 ? "rgba(22, 21, 24, 0.75)" : "rgba(22, 21, 24, 0.4)");
    expect(plain.transition).toBe("0s");
  }, 30_000);
});
