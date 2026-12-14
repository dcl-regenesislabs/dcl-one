import { apiSource } from "../api";

/** Catalyst resolves canonical scene identities, including retired scenes and parcel aliases. */
export const loadPlace = apiSource.fetchPlace;
