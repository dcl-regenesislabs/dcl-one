// What the preview build wrote for the worker (data.mts): its routes and the docs text.
// @ts-ignore The file exists only after the preview build.
import data from "../../build/preview-data.json";
import type { PreviewData } from "./data.mts";

// Where the Sites server finds the docs mirror in a preview; docs-fs.mts answers reads under it.
export const DOCS_DIR = "/preview-docs";

export default data as PreviewData;
