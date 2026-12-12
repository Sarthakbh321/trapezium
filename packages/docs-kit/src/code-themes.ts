/**
 * Syntax colours for Shiki. Build-time only, through `source.config.ts`. Quiet on purpose: violet for
 * the language's own words, greys for the rest.
 */
function codeTheme(
  type: "light" | "dark",
  colour: { text: string; keyword: string; string: string; name: string; comment: string },
) {
  return {
    name: `trapezium-${type}`,
    type,
    colors: { "editor.background": "#00000000", "editor.foreground": colour.text },
    settings: [
      { settings: { foreground: colour.text } },
      {
        scope: ["comment", "punctuation.definition.comment"],
        settings: { foreground: colour.comment },
      },
      {
        scope: ["string", "string punctuation", "constant.character.escape"],
        settings: { foreground: colour.string },
      },
      {
        scope: [
          "keyword",
          "storage",
          "constant.language",
          "constant.numeric",
          "entity.name.tag",
          "variable.language",
        ],
        settings: { foreground: colour.keyword },
      },
      { scope: ["keyword.operator"], settings: { foreground: colour.text } },
      {
        scope: [
          "entity.name.function",
          "support.function",
          "meta.function-call.generic",
          "entity.name.type",
          "support.type.property-name",
          "entity.other.attribute-name",
        ],
        settings: { foreground: colour.name },
      },
    ],
  };
}

export const codeThemes = {
  light: codeTheme("light", {
    text: "#1a191d",
    keyword: "#6231d8",
    string: "#5f5d66",
    name: "#1a191d",
    comment: "#76747d",
  }),
  dark: codeTheme("dark", {
    text: "#ededf0",
    keyword: "#b79bfa",
    string: "#b3b1ba",
    name: "#ededf0",
    comment: "#8b8992",
  }),
};
