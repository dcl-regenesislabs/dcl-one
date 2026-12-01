// The request page's inline styles, shared by its generic card and its tip and gift screens.
import type { CSSProperties } from "react";

export const card: CSSProperties = {
  maxWidth: 460,
  margin: "6vh auto 0",
  padding: "28px 24px 32px",
  borderRadius: 12,
  background: "#1b1822",
  color: "#fcfcfc",
  fontFamily: "Inter, system-ui, sans-serif",
  textAlign: "center",
};
export const subtle: CSSProperties = { color: "#a09ba8", fontSize: 15, lineHeight: 1.5 };
export const codeBox: CSSProperties = {
  margin: "20px auto",
  padding: "16px 20px",
  borderRadius: 12,
  background: "#2c2837",
  display: "inline-block",
};
export const codeDigits: CSSProperties = {
  fontFamily: "ui-monospace, monospace",
  fontSize: 52,
  fontWeight: 700,
  letterSpacing: 6,
  lineHeight: 1,
  color: "#fff",
};
export const codeLabel: CSSProperties = { ...subtle, fontSize: 13, marginTop: 8, textTransform: "uppercase", letterSpacing: 1 };
export const detailBox: CSSProperties = {
  margin: "16px 0",
  padding: "12px 14px",
  borderRadius: 8,
  background: "#242030",
  fontFamily: "ui-monospace, monospace",
  fontSize: 13,
  lineHeight: 1.6,
  textAlign: "left",
  whiteSpace: "pre-wrap",
  wordBreak: "break-word",
  maxHeight: 220,
  overflow: "auto",
};
export const button: CSSProperties = {
  display: "block",
  width: "100%",
  padding: "14px 22px",
  borderRadius: 10,
  border: "none",
  background: "var(--brand-cta)",
  color: "#fff",
  fontSize: 16,
  fontWeight: 600,
  cursor: "pointer",
  marginTop: 12,
};
export const denyButton: CSSProperties = {
  ...button,
  background: "transparent",
  color: "#a09ba8",
  fontWeight: 500,
  marginTop: 8,
};
export const chip: CSSProperties = {
  display: "inline-block",
  padding: "4px 10px",
  borderRadius: 8,
  background: "#2c2837",
  fontFamily: "monospace",
  fontSize: 13,
  margin: "6px 0",
};
export const ackRow: CSSProperties = {
  ...subtle,
  display: "flex",
  gap: 8,
  textAlign: "left",
  alignItems: "flex-start",
  margin: "14px 2px 4px",
  fontSize: 14,
};
export const warningBox: CSSProperties = {
  ...subtle,
  margin: "12px 0 4px",
  padding: "12px 14px",
  borderRadius: 8,
  background: "#2c2837",
  textAlign: "left",
  fontSize: 13,
};
export const warningTitle: CSSProperties = { margin: "0 0 6px", fontWeight: 600, color: "#fcfcfc" };
export const warningList: CSSProperties = { margin: 0, paddingLeft: 18, lineHeight: 1.6 };
export const brandFooter: CSSProperties = {
  ...subtle,
  fontSize: 12,
  marginTop: 22,
  paddingTop: 14,
  borderTop: "1px solid #2c2837",
};
