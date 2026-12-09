/** @type {import('stylelint').Config} */
export default {
  extends: ["stylelint-config-standard"],
  rules: {
    // ── Tailwind v4 自定义 at-rule 放行（官方推荐清单）──
    "at-rule-no-unknown": [
      true,
      {
        ignoreAtRules: [
          "theme",
          "source",
          "plugin",
          "utility",
          "variant",
          "custom-variant",
          "apply",
          "reference",
          "config",
        ],
      },
    ],
    // @apply / @custom-variant 的 prelude 非 CSS 标准语法，本规则不识别
    "at-rule-prelude-no-invalid": null,

    // ── 项目治理：1px 实色边框禁令（与 ESLint ava-style/no-1px-border 同构）──
    // 中性描边统一 var(--hairline)（0.5px）；状态色 1px 用行内
    // /* stylelint-disable-line declaration-property-value-disallowed-list -- 原因 */ 登记
    "declaration-property-value-disallowed-list": [
      {
        "/^border(-top|-bottom|-left|-right)?$/": ["/^1px/"],
        "border-width": ["/^1px/"],
      },
      {
        message:
          "1px 中性边框请改用 var(--hairline)（0.5px）；状态色 1px 可行内 disable 登记原因",
      },
    ],

    // ── 命名约定按代码库现状校准 ──
    // keyframes 接受 camelCase 与 kebab-case 两种存量写法；类名允许 BEM（__ 元素 /
    // -- 修饰符，含第三方 react-flow__edge 覆盖）；自定义属性允许 Tailwind v4
    // 配对 token（--text-13--line-height）；字体族等关键词保留驼峰写法
    "keyframes-name-pattern": "^([a-z][a-zA-Z0-9]*|[a-z][a-z0-9]*(-[a-z0-9]+)*)$",
    "selector-class-pattern":
      "^([a-z][a-z0-9]*)(-[a-z0-9]+)*(__[a-z0-9-]+)?(--[a-z0-9-]+)?$",
    "custom-property-pattern": "^([a-z][a-z0-9]*)(-[a-z0-9]+)*(-{2}[a-z][a-z0-9-]*)?$",
    "value-keyword-case": [
      "lower",
      {
        ignoreProperties: ["font-family", "font", "text-rendering"],
        ignoreKeywords: ["currentColor"],
      },
    ],

    // ── 关闭纯书写风格类规则（属格式化工具职责；token 文件为有意排版）──
    "rule-empty-line-before": null,
    "at-rule-empty-line-before": null,
    "comment-empty-line-before": null,
    "custom-property-empty-line-before": null,
    "declaration-empty-line-before": null,
    "declaration-block-single-line-max-declarations": null,
    "no-duplicate-selectors": null,

    // ── 关闭记法现代化类规则（存量 legacy 记法全仓一致，统一迁移另行推进）──
    "color-function-notation": null,
    "color-function-alias-notation": null,
    "alpha-value-notation": null,
    "color-hex-length": null,
    "import-notation": null,
    "media-feature-range-notation": null,

    // Tauri WebView（Chromium）渲染必需的 -webkit-* 前缀
    "property-no-vendor-prefix": null,

    // 顶层 `&` 嵌套与第三方类名覆盖场景误报
    "nesting-selector-no-missing-scoping-root": null,

    // 级联顺序属有意编排（重排序有级联风险），不再强制
    "no-descending-specificity": null,
  },
};
