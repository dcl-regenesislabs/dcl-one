var __defProp = Object.defineProperty;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, { get: all[name], enumerable: true });
};
var __copyProps = (to, from, except, desc) => {
  if (from && typeof from === "object" || typeof from === "function") {
    for (let key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(to, key) && key !== except)
        __defProp(to, key, { get: () => from[key], enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable });
  }
  return to;
};
var __toCommonJS = (mod) => __copyProps(__defProp({}, "__esModule", { value: true }), mod);

// src/index.ts
var index_exports = {};
__export(index_exports, {
  onUpdate: () => onUpdate
});
module.exports = __toCommonJS(index_exports);

// src/hot.ts
function hot(ms) {
  const start = Date.now();
  let turns = 0;
  while (Date.now() - start < ms) turns += 1;
  return turns;
}

// src/index.ts
var { crdtSendToRenderer } = require("~system/EngineApi");
async function onUpdate() {
  hot(20);
  await crdtSendToRenderer({ data: new Uint8Array(0) });
}
//# sourceMappingURL=data:application/json;base64,ewogICJ2ZXJzaW9uIjogMywKICAic291cmNlcyI6IFsiLi4vc3JjL2luZGV4LnRzIiwgIi4uL3NyYy9ob3QudHMiXSwKICAibWFwcGluZ3MiOiAiOzs7Ozs7Ozs7Ozs7Ozs7Ozs7O0FBQUE7QUFBQTtBQUFBO0FBQUE7QUFBQTs7O0FDQU8sU0FBUyxJQUFJLElBQW9CO0FBQ3RDLFFBQU0sUUFBUSxLQUFLLElBQUk7QUFDdkIsTUFBSSxRQUFRO0FBQ1osU0FBTyxLQUFLLElBQUksSUFBSSxRQUFRLEdBQUksVUFBUztBQUN6QyxTQUFPO0FBQ1Q7OztBREZBLElBQU0sRUFBRSxtQkFBbUIsSUFBSSxRQUFRLG1CQUFtQjtBQUUxRCxlQUFzQixXQUFXO0FBQy9CLE1BQUksRUFBRTtBQUNOLFFBQU0sbUJBQW1CLEVBQUUsTUFBTSxJQUFJLFdBQVcsQ0FBQyxFQUFFLENBQUM7QUFDdEQ7IiwKICAibmFtZXMiOiBbXQp9Cg==
