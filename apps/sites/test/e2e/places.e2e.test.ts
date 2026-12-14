import { randomUUID } from "node:crypto";

import { Pool } from "pg";
import { afterEach, beforeEach, expect, it } from "vitest";

import { describeRequiringPg } from "./require-dep";

import { loadPlace } from "../../src/data/lib/catalyst/places/index.server";

const d = describeRequiringPg();
const GENESIS_PLAZA = "3ca25728-5b41-48f6-8e24-5cb0e3f2bb5d";

d("Sites place detail through Catalyst", () => {
  it("fetchPlace(id) returns the seeded row", async () => {
    const place = await loadPlace(GENESIS_PLAZA);
    expect(place).not.toBeNull();
    if (!place) return;
    expect(place.id).toBe(GENESIS_PLAZA);
    expect(place.title).toBe("Genesis Plaza");
    expect(place.base_position).toBe("-3,-2");
    expect(Array.isArray(place.positions)).toBe(true);
    expect(place.positions).toContain("-3,-2");
  });

  it("fetchPlace counts this node's own saves exactly as the node's places API does", async () => {
    const pool = new Pool({ connectionString: process.env.CATALYST_DATABASE_URL, max: 1 });
    // Raise the node-local counts and put them back: the database is the running node's.
    const raise = () =>
      pool.query(
        `INSERT INTO explore.place_interaction_counts (entity_id, favorites, likes, dislikes) VALUES ($1, 2, 2, 2)
         ON CONFLICT (entity_id) DO UPDATE SET favorites = place_interaction_counts.favorites + 2,
           likes = place_interaction_counts.likes + 2, dislikes = place_interaction_counts.dislikes + 2`,
        [GENESIS_PLAZA],
      );
    const restore = () =>
      pool.query(
        `UPDATE explore.place_interaction_counts SET favorites = favorites - 2, likes = likes - 2, dislikes = dislikes - 2
         WHERE entity_id = $1`,
        [GENESIS_PLAZA],
      );
    const counts = async () => {
      const place = await loadPlace(GENESIS_PLAZA);
      if (!place) throw new Error("the seeded place is missing");
      return [place.favorites, place.likes];
    };
    const served = async () => {
      const res = await fetch(`${process.env.CATALYST_URL}/places/api/places/${GENESIS_PLAZA}`);
      expect(res.status).toBe(200);
      const { data } = (await res.json()) as { data: { favorites: number; likes: number } };
      return [data.favorites, data.likes];
    };
    try {
      const before = await counts();
      await raise();
      try {
        const after = await counts();
        expect(after.map((n, i) => n - before[i]!)).toEqual([2, 2]);
        expect(after).toEqual(await served());
      } finally {
        await restore();
      }
    } finally {
      await pool.end();
    }
  });

  it("should resolve the legacy parcel alias to Genesis Plaza", async () => {
    // UUIDv5 in the URL namespace of the base parcel "-3,-2".
    expect((await loadPlace("b1b71133-7e38-5b92-987c-ef77ebccb783"))?.id).toBe(GENESIS_PLAZA);
  });

  it("fetchPlace(unknown) throws 404 CatalystError", async () => {
    await expect(loadPlace("00000000-0000-4000-8000-000000000000")).rejects.toMatchObject({
      status: 404,
    });
  });
});

d("when a mirrored place collides with a canonical scene identity", () => {
  let pool: Pool;
  let id: string;
  let world: string;

  beforeEach(async () => {
    pool = new Pool({ connectionString: process.env.CATALYST_DATABASE_URL, max: 1 });
    id = randomUUID();
    world = `sites-${id}.dcl.eth`;
    await pool.query("INSERT INTO worlds.worlds (name, title) VALUES ($1, 'Local scene')", [world]);
    await pool.query(
      `INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size)
       VALUES ($1, $2, '[]', '{"metadata":{"scene":{"base":"0,0"}}}', 'test', ARRAY['0,0'], 1)`,
      [world, id],
    );
    await pool.query(
      `INSERT INTO explore.world_scene_place (world_name, identity, entity_id, parcels)
       VALUES ($1, $2, $3, ARRAY['0,0'])`,
      [world, id, id],
    );
  });

  afterEach(async () => {
    try {
      await pool.query("DELETE FROM explore.place WHERE id = $1", [id]);
      await pool.query("DELETE FROM explore.world_scene_place WHERE identity = $1", [id]);
      await pool.query("DELETE FROM worlds.worlds WHERE name = $1", [world]);
    } finally {
      await pool.end();
    }
  });

  it("should serve the local scene before retirement and honor its retirement over the mirror", async () => {
    expect((await loadPlace(id))?.title).toBe("Local scene");
    await pool.query(
      `INSERT INTO explore.place (id, base_position, title, raw)
       VALUES ($1, '0,0', 'Mirror', '{"positions":["0,0"]}')`,
      [id],
    );
    expect((await loadPlace(id))?.title).toBe("Local scene");
    await pool.query(
      "UPDATE explore.world_scene_place SET active = false, entity_id = NULL WHERE identity = $1",
      [id],
    );
    await expect(loadPlace(id)).rejects.toMatchObject({ status: 404 });
  });
});
