import { describe, expect, it } from "vitest";
import { stylesheetsOf } from "./stylesheets";

const ORDER = "@layer dcl.reset, dcl.foundations, dcl.components;";

describe("the stylesheets a document states", () => {
  it("should read inline styles and stylesheet links in document order, whatever the order of a link's attributes", () => {
    expect(
      stylesheetsOf(`<style>${ORDER}</style><link href="/b.css" rel="stylesheet"><link rel="stylesheet" href="/c.css" />`),
    ).toEqual([{ inline: ORDER }, { href: "/b.css" }, { href: "/c.css" }]);
  });

  it("should leave out links that are not stylesheets, a rel inside another attribute's name included", () => {
    expect(
      stylesheetsOf('<link rel="icon" href="/logo.svg"><link data-rel="stylesheet" href="/a.css"><link rel="modulepreload" href="/b.js">'),
    ).toEqual([]);
  });

  it("should put a stylesheet linked before the inline order first, with a later link still counted", () => {
    // What the layer-order tests must refuse: a page that links a stylesheet, href first, ahead of its statement. They
    // still find a linked stylesheet, so the only check that fails is the one on the first stylesheet.
    const sheets = stylesheetsOf(`<link href="/early.css" rel="stylesheet"><style>${ORDER}</style><link rel="stylesheet" href="/late.css">`);
    expect(sheets[0]).toEqual({ href: "/early.css" });
    expect(sheets.filter((sheet) => sheet.inline === undefined)).toHaveLength(2);
  });

  it("should give a stylesheet link without an href as null", () => {
    expect(stylesheetsOf('<link rel="stylesheet">')).toEqual([{ href: null }]);
  });
});
