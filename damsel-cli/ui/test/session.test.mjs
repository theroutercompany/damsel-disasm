// What the page does with the server's session answer, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const image = {
  imageId: "1",
  fileName: "tool",
  architecture: "arm64",
  entryPoint: "0x100000460",
  sections: [{ name: "__TEXT,__text", executable: true }],
  defaultSection: "__TEXT,__text",
};

test("project_mode_lists_sources", async () => {
  const { boundProject, projectSummary, placeAfterStart } = await loadApp();

  const project = boundProject({
    project: {
      id: "/work/tool.damsel",
      name: "tool",
      sources: [
        { id: 1, kind: "macho_image", label: "tool" },
        { id: 2, kind: "debug_info", label: null },
      ],
      image,
    },
  });
  assert.equal(project.name, "tool");
  assert.equal(project.image.imageId, "1");
  assert.deepEqual(project.sources, [
    { id: 1, kind: "macho_image", label: "tool" },
    { id: 2, kind: "debug_info", label: "" },
  ]);
  assert.equal(projectSummary(project), "project tool · 2 sources");
  assert.equal(projectSummary({ ...project, sources: project.sources.slice(0, 1) }), "project tool · 1 source");
  assert.equal(projectSummary(null), "");

  // A server started without a project, an older server, or an answer the
  // page cannot use: the page starts as before.
  for (const answer of [
    { project: null },
    {},
    null,
    "project",
    { project: { id: "/p", name: "p", sources: [], image: null } },
    { project: { id: "/p", name: "p", sources: "none", image } },
    { project: { id: 7, name: "p", sources: [], image } },
    { project: { id: "/p", name: "p", sources: [], image: { ...image, imageId: "" } } },
  ]) {
    assert.equal(boundProject(answer), null, JSON.stringify(answer));
  }

  // Where the page opens: a place in the URL first, then the place a reload
  // of this same image left, else the image's default section.
  const stored = { image, location: "0x100000470" };
  assert.equal(placeAfterStart(project, stored, "0x100000480"), "0x100000480");
  assert.equal(placeAfterStart(project, stored, null), "0x100000470");
  assert.equal(placeAfterStart(project, null, null), null);
  // The stored place belongs to an upload, not to the project's image.
  const other = { image: { ...image, imageId: "2" }, location: "0x100000470" };
  assert.equal(placeAfterStart(project, other, null), null);
});
