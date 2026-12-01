import type { TabsBarLinkProps } from "@dcl/one-ui";
import { Link } from "react-router";

export function ShopRouteLink({ href, ...props }: TabsBarLinkProps) {
  return <Link to={href} {...props} />;
}
