import { useState } from "react";
import { useIsMutating, useMutation, useQueryClient } from "@tanstack/react-query";
import {
  CardActionButton,
  GeneralDislike,
  GeneralDislikeFilled,
  GeneralFavorites,
  GeneralFavoritesFilled,
  GeneralLike,
  GeneralLikeFilled,
  AnchoredMenu,
  MenusShare,
  SocialLink,
  SocialX,
  useShareMenu,
  Spinner,
  type PlaceCardData,
} from "@dcl/one-ui";

import type { AuthIdentity } from "@/data/lib/auth/types";
import { copyToClipboard } from "@/data/lib/creators/clipboard";
import { usePlaceViewer } from "./usePlaceViewer";
import { openSignIn } from "../components/auth/signin-store";

export type ActionNotice = { message: string; error?: boolean };
type Action = "Like" | "Dislike" | "Favorite";
const icons = {
  Like: [GeneralLike, GeneralLikeFilled],
  Dislike: [GeneralDislike, GeneralDislikeFilled],
  Favorite: [GeneralFavorites, GeneralFavoritesFilled],
} as const;

export function PlaceCardActions({
  card,
  identity,
  reached,
  knownFavorite,
  onNotice,
}: {
  card: PlaceCardData;
  identity: AuthIdentity | null;
  reached: boolean;
  knownFavorite: boolean;
  onNotice: (notice: ActionNotice) => void;
}) {
  const { query, write } = usePlaceViewer(identity, card.id, reached);
  const client = useQueryClient();
  const [waitingAction, setWaitingAction] = useState<Action | null>(null);
  const { trigger: shareTrigger, menu: shareMenu } = useShareMenu(`Share ${card.title}`);
  const mutationKey = ["place-actions", identity?.signer.toLowerCase(), card.id];
  const saving = useIsMutating({ mutationKey }) > 0;
  const save = useMutation({
    mutationKey,
    mutationFn: write,
    onError: () => onNotice({ message: "Could not update this place. Try again.", error: true }),
  });
  function toggle(action: Action) {
    if (!identity) return openSignIn();
    if (client.isMutating({ mutationKey })) return;
    if (!query.data) {
      if (waitingAction) return;
      setWaitingAction(action);
      onNotice({ message: "Loading your saved place actions. Try again in a moment." });
      void query.refetch({ cancelRefetch: false }).then((result) => {
        setWaitingAction(null);
        if (result.isError) onNotice({ message: "Could not load your saved place actions. Try again.", error: true });
      });
      return;
    }
    if (action === "Favorite") save.mutate({ favorite: !query.data.favorite });
    else {
      const value = action === "Like";
      save.mutate({ liked: query.data.liked === value ? null : value });
    }
  }
  const url = () => new URL(card.href, window.location.origin).href;
  async function copyLink() {
    const copied = await copyToClipboard(url());
    onNotice(copied ? { message: "Place link copied." } : { message: "Could not copy the place link.", error: true });
  }
  const data = query.data;
  const pressed = {
    Like: data ? data.liked === true : identity ? undefined : false,
    Dislike: data ? data.liked === false : identity ? undefined : false,
    Favorite: data?.favorite ?? (knownFavorite ? true : identity ? undefined : false),
  };
  return (
    <>
      {(["Like", "Dislike", "Favorite"] as const).map((label) => {
        const Icon = icons[label][pressed[label] ? 1 : 0];
        const loading = waitingAction === label && !data;
        return (
          <CardActionButton
            key={label}
            appearance="toggle"
            size="lg"
            aria-label={`${label} ${card.title}`}
            aria-pressed={pressed[label]}
            aria-busy={loading || undefined}
            aria-disabled={(Boolean(identity) && !data) || saving || undefined}
            onClick={() => toggle(label)}
            icon={loading ? <Spinner variant="light" size={24} aria-hidden="true" /> : <Icon size={24} aria-hidden="true" />}
          />
        );
      })}
      {/* The Share menu the Explorer HUD's place cards open: Share on X, or Copy link. */}
      <CardActionButton appearance="toggle" size="lg" {...shareTrigger} icon={<MenusShare size={24} aria-hidden="true" />} />
      <AnchoredMenu
        {...shareMenu}
        items={[
          {
            label: "Share on X",
            icon: <SocialX size={18} aria-hidden="true" />,
            onClick: () => window.open(`https://x.com/intent/post?text=${encodeURIComponent(card.title)}&url=${encodeURIComponent(url())}`, "_blank", "noopener"),
          },
          { label: "Copy link", icon: <SocialLink size={18} aria-hidden="true" />, onClick: () => void copyLink() },
        ]}
      />
    </>
  );
}
