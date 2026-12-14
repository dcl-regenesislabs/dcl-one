// The visitor's choice to hide the holiday campaign's decorations, kept in a cookie so the server renders it too.
import { createContext, useContext, useSyncExternalStore } from "react";

import { parseCookies } from "@/core/lib/telemetry/session";

export const HOLIDAY_DECORATIONS_COOKIE = "dcl_shop_holiday_decorations";
const CHANGED = "dcl-shop-holiday-decorations";
const YEAR_S = 365 * 24 * 60 * 60;

/** Whether a cookie string (a request's header, `document.cookie`) turns the decorations off. */
export function holidayDecorationsOffIn(cookies: string | null | undefined): boolean {
  return parseCookies(cookies)[HOLIDAY_DECORATIONS_COOKIE] === "off";
}

/** The server's answer for this document (root's loader), so the first paint and hydration agree with it. */
export const HolidayDecorationsServerContext = createContext(true);

const readOn = () => !holidayDecorationsOffIn(document.cookie);

function subscribe(onChange: () => void): () => void {
  window.addEventListener(CHANGED, onChange);
  return () => window.removeEventListener(CHANGED, onChange);
}

export function setHolidayDecorations(on: boolean): void {
  const secure = location.protocol === "https:" ? "; secure" : "";
  document.cookie = on
    ? `${HOLIDAY_DECORATIONS_COOKIE}=; path=/; max-age=0; samesite=lax${secure}`
    : `${HOLIDAY_DECORATIONS_COOKIE}=off; path=/; max-age=${YEAR_S}; samesite=lax${secure}`;
  window.dispatchEvent(new Event(CHANGED));
}

/** Whether the visitor keeps the decorations: on until turned off. */
export function useHolidayDecorations(): boolean {
  const serverOn = useContext(HolidayDecorationsServerContext);
  return useSyncExternalStore(subscribe, readOn, () => serverOn);
}
