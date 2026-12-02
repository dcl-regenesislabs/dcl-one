// from: shop@94584a5c:app/src/lib/store.ts; marketplace@f3956826:webapp/src/modules/store/{actions,sagas,utils}.ts
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

export type CreatorStore = {
  cover: string;
  coverHash: string;
  description: string;
  links: { website: string; twitter: string; discord: string; facebook: string };
};

export const emptyStore = (): CreatorStore => ({ cover: "", coverHash: "", description: "", links: { website: "", twitter: "", discord: "", facebook: "" } });

export const storeUrn = (address: string) => `urn:decentraland:off-chain:marketplace-stores:${address.toLowerCase()}`;

export type StoreEntity = {
  content?: { file: string; hash: string }[];
  metadata?: { description?: string; images?: { name: string; file: string }[]; links?: { name: string; url: string }[] };
};

function linkUrl(links: { name: string; url: string }[] | undefined, name: string): string {
  const url = links?.find((l) => l.name === name)?.url ?? "";
  return url.startsWith("https://") ? url : "";
}

export function storeFromEntity(entity: StoreEntity | undefined, peer: string): CreatorStore {
  if (!entity?.metadata) return emptyStore();
  const coverFile = entity.metadata.images?.find((img) => img.name === "cover")?.file;
  const coverHash = coverFile ? entity.content?.find((c) => c.file === coverFile)?.hash : undefined;
  return {
    cover: coverHash ? `${peer}/content/contents/${coverHash}` : "",
    coverHash: coverHash ?? "",
    description: (entity.metadata.description ?? "").trim(),
    links: {
      website: linkUrl(entity.metadata.links, "website"),
      twitter: linkUrl(entity.metadata.links, "twitter"),
      discord: linkUrl(entity.metadata.links, "discord"),
      facebook: linkUrl(entity.metadata.links, "facebook"),
    },
  };
}

export const LINK_TYPES = ["website", "twitter", "discord", "facebook"] as const;
export type LinkType = (typeof LINK_TYPES)[number];

export const LINK_PREFIX: Record<LinkType, string> = {
  website: "https://",
  twitter: "https://www.twitter.com/",
  discord: "https://discord.gg/",
  facebook: "https://www.facebook.com/",
};

/** The editable draft (marketplace UPDATE_LOCAL_STORE edits it; REVERT_LOCAL_STORE resets it to the saved store). */
export type StoreDraft = {
  cover: string;
  coverName: string;
  coverHash: string;
  description: string;
  links: Record<LinkType, string>;
};

function coverNameFromUrl(url: string): string {
  const base = decodeURIComponent(url.split("?")[0]!.split("/").pop() || "");
  return `cover/${base || "cover.jpeg"}`;
}

export function draftFromStore(store: CreatorStore): StoreDraft {
  return {
    cover: store.cover,
    coverName: store.cover ? coverNameFromUrl(store.cover) : "",
    coverHash: store.coverHash,
    description: store.description,
    links: { ...store.links },
  };
}

/** Empty is valid (the link is omitted); otherwise it must carry its prefix. */
export function isValidLink(type: LinkType, value: string): boolean {
  return value === "" || value.startsWith(LINK_PREFIX[type]);
}

/** The STORE entity metadata (@dcl/schemas `Store`), shaped as the classic Marketplace deploys it. */
export function buildStoreMetadata(address: string, draft: StoreDraft) {
  const owner = address.toLowerCase();
  const links = LINK_TYPES.filter((name) => draft.links[name]).map((name) => ({ name, url: draft.links[name] }));
  const images = draft.cover && draft.coverName ? [{ name: "cover", file: draft.coverName }] : [];
  return { id: storeUrn(owner), owner, description: draft.description, images, links, version: 1 };
}
