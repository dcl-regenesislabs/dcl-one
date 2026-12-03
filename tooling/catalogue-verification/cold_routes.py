"""Measure the first read of each catalogue page on a private PostgreSQL clone."""
import argparse
import getpass
import json
import os
from pathlib import Path
import re
import subprocess
from urllib.parse import urlencode

ROUTES = {
    "newest": "/v3/catalog/unified?sortBy=newest&first=24",
    "expensive": "/v3/catalog/unified?sortBy=most_expensive&first=24",
    "epic": "/v3/catalog/unified?rarity=epic&sortBy=cheapest&first=24",
    "wearable": "/v3/catalog/unified?category=wearable&sortBy=newest&onSale=true&groupBy=item&first=48",
    "primary": "/v3/catalog/unified?listingType=primary&sortBy=newest&onSale=true&first=12",
    "nfts-matic": "/v1/nfts?network=MATIC&isOnSale=true&sortBy=recently_listed&first=24",
    "nfts-ethereum": "/v1/nfts?network=ETHEREUM&isOnSale=true&sortBy=recently_listed&first=24",
    "orders-matic": "/v1/orders?status=open&network=MATIC&sortBy=recently_listed&first=24",
    "orders-ethereum": "/v1/orders?status=open&network=ETHEREUM&first=24",
    "catalog": "/v1/catalog?isOnSale=true&sortBy=recently_listed&first=24",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("pgdata", "socket", "binary", "evict", "out"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--database", required=True)
    parser.add_argument("--route", choices=ROUTES, action="append")
    parser.add_argument("--warm", action="store_true")
    parser.add_argument("--compare", type=Path, help="directory of ordered baseline pages")
    args = parser.parse_args()
    env = dict(os.environ, PGHOST=str(args.socket), PGDATABASE=args.database, PGUSER=getpass.getuser())
    def run(*cmd):
        return subprocess.check_output(cmd, env=env, text=True).strip()

    def sql(stmt):
        return run("psql", "-XAtv", "ON_ERROR_STOP=1", "-c", stmt)

    if Path(sql("SHOW data_directory")).resolve() != args.pgdata.resolve() or sql("SHOW listen_addresses"):
        raise ValueError("use a dedicated socket-only benchmark cluster")
    if sql("SHOW server_version_num")[:2] != "17":
        raise ValueError("this measurement requires PostgreSQL 17")
    args.out.mkdir(parents=True, exist_ok=True)
    oid = sql("SELECT oid FROM pg_database WHERE datname=current_database()")
    log = args.pgdata / sql("SELECT pg_current_logfile('jsonlog')")
    failures = []
    for name in args.route or ROUTES:
        folder = args.out / name
        folder.mkdir(exist_ok=True)
        run("pg_ctl", "-D", args.pgdata, "stop", "-m", "fast")
        try:
            files = sorted((args.pgdata / "base" / oid).iterdir())
            cache = run(args.evict, *(f for f in files if f.is_file()))
            (folder / "cache.txt").write_text(cache + "\n")
            if not re.search(r'\b0 after,', cache):
                raise RuntimeError(f"database pages still cached: {cache}")
        finally:
            run("pg_ctl", "-D", args.pgdata, "-l", args.pgdata.parent / "restart.log", "start")
        if sql("SELECT count(*) FROM pg_buffercache WHERE reldatabase=" + oid +
               " AND relfilenode IN (SELECT pg_relation_filenode(oid) FROM pg_class WHERE relnamespace='shop'::regnamespace)") != "0":
            raise RuntimeError("Shop relation pages already resident in PostgreSQL")
        for mode in (["cold", "warm"] if args.warm else ["cold"]):
            offset = log.stat().st_size
            page = folder / (mode + "-page.json")
            db_url = "postgres:///" + args.database + "?" + urlencode({"host": str(args.socket), "user": getpass.getuser()})
            proc = subprocess.run([args.binary, "catalogue_fixture_page", "--ignored", "--nocapture", "--test-threads=1"],
                                  env=dict(env, CATALOGUE_FIXTURE_URL=db_url, CATALOGUE_ROUTE=ROUTES[name],
                                           CATALOGUE_PAGE_FILE=str(page)), capture_output=True, text=True)
            (folder / (mode + ".log")).write_text(proc.stdout + proc.stderr)
            if proc.returncode:
                failures.append(f"{name} {mode}: route failed; see {folder / (mode + '.log')}")
                print(failures[-1], flush=True)
                break
            with log.open("rb") as f:
                f.seek(offset)
                records = [json.loads(line) for line in f if line.strip()]
            plans = [json.loads(r["message"].split("plan:\n", 1)[1]) for r in records
                     if r.get("application_name") == "catalogue_fixture_page" and "plan:\n" in r.get("message", "")]
            if not plans:
                raise RuntimeError("no instrumented route statements")
            (folder / (mode + "-plans.json")).write_text(json.dumps(plans))
            roots = [p["Plan"] for p in plans]
            result = {"route":ROUTES[name], "mode":mode, "statements":len(roots),
                      "ms":float(re.search(r"route_ms=([\d.]+)", proc.stdout)[1]),
                      "shared_hits":sum(p.get("Shared Hit Blocks",0) for p in roots),
                      "shared_reads":sum(p.get("Shared Read Blocks",0) for p in roots),
                      "total":json.loads(page.read_bytes())["total"]}
            (folder / (mode + "-result.json")).write_text(json.dumps(result) + "\n")
            print(json.dumps(result), flush=True)
            if args.compare:
                reference = args.compare / name / (mode + "-page.json")
                expected = json.loads(reference.read_bytes())
                actual = json.loads(page.read_bytes())
                if expected != actual:
                    failures.append(f"{name} {mode}: ordered page or total differs from {reference}")
                    print(failures[-1], flush=True)
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
