// Runs before the Sites server loads: its modules read these when they start.
import process from "node:process";
import data, { DOCS_DIR } from "./built.mts";

process.env.NODE_ENV = "production";
process.env.CATALYST_URL = data.backend;
process.env.DOCS_CONTENT_DIR = DOCS_DIR;
