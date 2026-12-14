import { Button } from "@dcl/one-ui";

import { useAuth } from "@/data/lib/auth/context";
import styles from "./ConnectButton.module.css";
import { openSignIn } from "./signin-store";

function shortAddress(addr: string): string {
  return `${addr.slice(0, 6)}\u{2026}${addr.slice(-4)}`;
}

type ConnectButtonProps = {
  label?: string;
  className?: string;
};

export default function ConnectButton({ label, className }: ConnectButtonProps) {
  const auth = useAuth();

  if (auth.isConnected && auth.address) {
    return (
      <Button
        variant="secondary"
        size="md"
        viewport="responsive"
        className={[styles.address, className].filter(Boolean).join(" ")}
        leadingIcon={<span className={styles.dot} />}
        onClick={auth.disconnect}
        title={`${auth.address} \u{2014} click to disconnect`}
      >
        {label ?? shortAddress(auth.address)}
      </Button>
    );
  }

  const connecting = auth.status === "connecting";
  return (
    <Button size="md" viewport="responsive" className={className} disabled={connecting} onClick={() => openSignIn()}>
      {connecting ? "Connecting\u{2026}" : auth.status === "expired" ? "Sign in again" : "Sign in"}
    </Button>
  );
}
