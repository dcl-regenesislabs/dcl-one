import { ShopCatalogueFilters, type ShopCatalogueFiltersProps } from "@dcl/one-ui";
import { CollectionFilter, CreatorFilter, useCollectionName, useCreatorNames } from "./PickerFilters";

type Props = Omit<ShopCatalogueFiltersProps, "creatorPicker" | "collectionPicker"> & {
  /** The creators and collection pickers, offered when their handlers are given. */
  creators?: string[];
  onCreators?: (creators: string[]) => void;
  collection?: string | null;
  onCollection?: (collection: string | null) => void;
  /** The collection search offers only collections on primary sale (the grid shows creator listings only). */
  collectionOnSale?: boolean;
};

export default function Filters({ creators = [], onCreators, collection = null, onCollection, collectionOnSale, ...props }: Props) {
  const names = useCreatorNames(onCreators ? creators : []);
  const collectionName = useCollectionName(onCollection ? collection : null);
  return <ShopCatalogueFilters {...props}
    creatorPicker={onCreators ? {content:<CreatorFilter creators={creators} onChange={onCreators} />,summary:creators.map(a=>names[a]).join(", "),selected:creators.length>0} : undefined}
    collectionPicker={onCollection ? {content:<CollectionFilter collection={collection} onSale={!!collectionOnSale} onChange={onCollection}/>,summary:collectionName??"",selected:!!collection} : undefined}
  />;
}
