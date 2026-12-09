import js from "@eslint/js";
import globals from "globals";
import reactHooks from "eslint-plugin-react-hooks";
import reactRefresh from "eslint-plugin-react-refresh";
import tseslint from "typescript-eslint";

/* ── ava-style：设计 token 治理规则（原 scripts/style-guard.mjs 迁移）────────
 * 组件层（ts/tsx）5 类硬编码样式拦截，规则语义与原 guard 保持一致：
 *   1. no-raw-hex             — 裸 hex 色值（设计色必须走 design-tokens.css 语义 token；
 *                               token 源文件 src/assets/** 为 hex 定义处，不适用）
 *   2. no-1px-border          — 1px 中性实色边框（中性描边统一 var(--hairline) 0.5px）
 *   3. no-palette-class       — Tailwind 原生调色板类（语义色走 design token）
 *   4. no-off-scale-radius    — 分档之外的 rounded-[Npx]（档内 4/8/12/16/20/28/999 放行，
 *                               分档见 docs/design/ui-radius.md）
 *   5. no-arbitrary-font-size — 任意值字号 text-[Npx]（归 index.css @theme --text-N 标尺）
 *
 * 例外登记（行业标准机制）：行内注释注明原因，
 *   // eslint-disable-next-line ava-style/no-raw-hex -- 渠道品牌色：钉钉官方 logo 主色
 */

const HEX_PATTERN = /(?<![\w)#])#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})\b/;
const BORDER_1PX_PATTERN =
  /border-(?:[xytrbl]-)?\[1px\]|border(?:-(?:top|bottom|left|right))?:\s*1px\s+(?:solid|dashed|dotted)|border-width:\s*1px/;
const PALETTE_PATTERN =
  /\b(?:bg|text|border|ring|fill|stroke|from|to|via|decoration|divide|outline|accent|caret|placeholder)-(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3}(?:\/\d{1,3})?\b/;
const ARBITRARY_FONT_SIZE_PATTERN = /text-\[\d+(?:\.\d+)?px\]/;
/** 圆角字面量：px / rem / em 三种单位与小数均纳入，避免换单位绕过分档 */
const RADIUS_LITERAL_PATTERN =
  /rounded(?:-(?:t|r|b|l|tl|tr|br|bl))?-\[(\d+(?:\.\d+)?)(px|rem|em)\]/g;
/** 档内圆角（px，对齐 docs/design/ui-radius.md 分档表：xs4/sm8/md12/lg16/xl20/panel28/pill999） */
const RADIUS_SCALE = [4, 8, 12, 16, 20, 28, 999];
/** rem/em 按 16px 基准换算，容差吸收浮点误差 */
const RADIUS_EPSILON = 0.01;
/** xs/sm/md/lg/xl 均有同名语义工具类，不应再写成 var() 表达式 */
const VAR_RADIUS_PATTERN =
  /rounded(?:-(?:t|r|b|l|tl|tr|br|bl))?-\[var\(--radius-(?:xs|sm|md|lg|xl)\)\]/;
/** 表面组合回归检测：任意档位描边 + surface 背景 + 四向内边距同时出现，应改用 surface-* / surface-inset-* 原语；
 *  描边色非 subtle 时叠加 surface-border-default 修饰类（只设变量，不改属性）。
 *  前缀负向断言排除 hover:/focus: 等状态修饰——状态色反馈不属于「自拼静态组合」。 */
const RECOMPOSED_SURFACE_PATTERN =
  /(?=.*(?<![\w:])border-\[var\(--color-border-(?:subtle|default|strong)\)\])(?=.*(?<![\w:])bg-\[var\(--color-bg-settings-(?:soft|card)\)\])(?=.*\bp-\d(?:\.5)?(?![a-z-]))/;
/** 字段组合回归检测：border-default 描边 + input 底色 + 圆角同时出现，应改用 field 原语（同样排除状态修饰前缀） */
const RECOMPOSED_FIELD_PATTERN =
  /(?=.*(?<![\w:])border-\[var\(--color-border-default\)\])(?=.*(?<![\w:])bg-\[var\(--color-bg-input\)\])(?=.*\brounded(?:-(?:xs|sm|md))?(?![\w-]))/;
/** 虚线占位组合回归检测：dashed 描边 + border-default + 圆角同时出现，应改用 dropzone 原语；
 *  排除 border-2 等加粗虚线（大空态 2px 虚线档位不属于 hairline 原语） */
const RECOMPOSED_DROPZONE_PATTERN =
  /^(?=.*border-dashed)(?=.*(?<![\w:])border-\[var\(--color-border-default\)\])(?=.*\brounded-md\b)(?!.*border-2)/;
/** hover 反馈一律走颜色：hover 改描边在 0.5px 下几乎不可见，且与底色/文字色反馈重复 */
const HOVER_BORDER_PATTERN = /hover:border-/;
/** 遗留无档位边框别名：--color-border 已并入三档（subtle/default/strong），引用一律改用 --color-border-default */
const LEGACY_BORDER_ALIAS_PATTERN = /var\(--color-border\)/;

/** 原生 title 充当 tooltip 的 DOM 元素白名单：iframe 的 title 是无障碍必需属性，不属提示 */
const NATIVE_TITLE_ALLOWED_ELEMENTS = new Set(["iframe"]);

/** 构造扫描字符串字面量 / 模板片段的规则：test(text) 为真即报违例 */
function stringScannerRule(message, test) {
  return {
    meta: { type: "problem", docs: { description: message }, schema: [] },
    create(context) {
      const check = (node, text) => {
        if (text && test(text)) context.report({ node, message });
      };
      return {
        Literal(node) {
          if (typeof node.value === "string") check(node, node.value);
        },
        TemplateElement(node) {
          check(node, node.value.raw);
        },
      };
    },
  };
}

function offScaleRadius(text) {
  for (const m of text.matchAll(RADIUS_LITERAL_PATTERN)) {
    const px = m[2] === "px" ? parseFloat(m[1]) : parseFloat(m[1]) * 16;
    const onScale = RADIUS_SCALE.some((step) => Math.abs(step - px) < RADIUS_EPSILON);
    if (!onScale) return true;
  }
  return false;
}

const avaStyle = {
  rules: {
    "no-raw-hex": stringScannerRule(
      "裸 hex 色值，请改用 design-tokens.css 语义 token（例外用行内 eslint-disable-next-line ava-style/no-raw-hex -- 原因 登记）",
      (text) => !/url\(#/i.test(text) && HEX_PATTERN.test(text),
    ),
    "no-1px-border": stringScannerRule(
      "1px 中性边框，中性描边统一 var(--hairline)（0.5px）；状态色 1px 可行内 disable 登记原因",
      (text) => BORDER_1PX_PATTERN.test(text),
    ),
    "no-palette-class": stringScannerRule(
      "Tailwind 原生调色板类，请改用 design-tokens.css 语义 token（如 --color-success/warning/error 及其 -subtle 变体）",
      (text) => PALETTE_PATTERN.test(text),
    ),
    "no-off-scale-radius": stringScannerRule(
      "非分档圆角字面量（px/rem/em 均校验），分档见 docs/design/ui-radius.md（4/8/12/16/20/28/999px）；请改用 rounded-xs/sm/md/lg/xl/2xl 语义类",
      offScaleRadius,
    ),
    "no-arbitrary-font-size": stringScannerRule(
      "任意值字号 text-[Npx]，请归入 index.css @theme 数值字号标尺（--text-N）",
      (text) => ARBITRARY_FONT_SIZE_PATTERN.test(text),
    ),
    "no-var-radius-expression": stringScannerRule(
      "可被语义类替代的圆角变量表达式，请直接写 rounded-xs/sm/md/lg/xl（仅 --radius-panel/omnibox/chip/full 无对应工具类，允许用 var）",
      (text) => VAR_RADIUS_PATTERN.test(text),
    ),
    "no-recomposed-surface": stringScannerRule(
      "自拼的「圆角 + subtle 描边 + settings-soft 背景 + 四向内边距」组合，请改用 surface-panel / surface-card / surface-row 原语",
      (text) => RECOMPOSED_SURFACE_PATTERN.test(text),
    ),
    "no-recomposed-field": stringScannerRule(
      "自拼的「圆角 + border-default 描边 + input 底色」组合，请改用 field / field-sm / field-xs 原语",
      (text) => RECOMPOSED_FIELD_PATTERN.test(text),
    ),
    "no-recomposed-dropzone": stringScannerRule(
      "自拼的「圆角 + 虚线 border-default 描边」组合，请改用 dropzone 原语",
      (text) => RECOMPOSED_DROPZONE_PATTERN.test(text),
    ),
    "no-hover-border": stringScannerRule(
      "hover 态不使用描边提示（0.5px 下几乎不可见），请改用 hover:text-* / hover:bg-* 颜色反馈",
      (text) => HOVER_BORDER_PATTERN.test(text),
    ),
    "no-legacy-border-alias": stringScannerRule(
      "遗留无档位边框别名 var(--color-border)，已并入三档边框色，请改用 var(--color-border-default)",
      (text) => LEGACY_BORDER_ALIAS_PATTERN.test(text),
    ),
    "no-native-title": {
      meta: {
        type: "problem",
        docs: {
          description:
            "原生 title 充当 tooltip（跟随系统绘制，脱离设计体系且不可键盘访问），请改用 components/common/Tooltip",
        },
        schema: [],
      },
      create(context) {
        return {
          JSXAttribute(node) {
            if (node.name?.name !== "title") return;
            const opening = node.parent;
            if (opening?.type !== "JSXOpeningElement") return;
            const nameNode = opening.name;
            // 仅约束原生 DOM 元素（小写开头）；组件 props（Modal/SectionHeader 等）不受限
            if (nameNode?.type !== "JSXIdentifier" || !/^[a-z]/.test(nameNode.name)) return;
            if (NATIVE_TITLE_ALLOWED_ELEMENTS.has(nameNode.name)) return;
            context.report({
              node,
              message:
                "原生 title 充当 tooltip 会跟随系统绘制（白底直角、暗色主题突兀、键盘不可达），请改用 components/common/Tooltip；确需保留时用行内 eslint-disable-next-line ava-style/no-native-title -- 原因 登记",
            });
          },
        };
      },
    },
  },
};

export default tseslint.config(
  { ignores: ["dist", "src-tauri", "scripts"] },
  js.configs.recommended,
  tseslint.configs.recommended,
  {
    files: ["**/*.{ts,tsx}"],
    languageOptions: { globals: globals.browser },
    plugins: { "ava-style": avaStyle },
    rules: {
      "ava-style/no-raw-hex": "error",
      "ava-style/no-1px-border": "error",
      "ava-style/no-palette-class": "error",
      "ava-style/no-off-scale-radius": "error",
      "ava-style/no-arbitrary-font-size": "error",
      // 分档/原语/交互门禁（存量已迁移清零，直接 error 防回归）
      "ava-style/no-var-radius-expression": "error",
      "ava-style/no-recomposed-surface": "error",
      "ava-style/no-recomposed-field": "error",
      "ava-style/no-recomposed-dropzone": "error",
      "ava-style/no-hover-border": "error",
      "ava-style/no-legacy-border-alias": "error",
      "ava-style/no-native-title": "error",
      // 存量噪声降级为 warn：TS 严格化另行推进，本次以样式治理门禁为主
      "@typescript-eslint/no-explicit-any": "warn",
    },
  },
  // react-hooks v7 的 recommended 预设捆绑了 Compiler 系新规则（set-state-in-effect /
  // refs / purity / immutability 等），对存量代码噪声过大——仅启用经典双规则，
  // Compiler 系规则待专项治理后另行启用
  {
    files: ["**/*.{ts,tsx}"],
    plugins: { "react-hooks": reactHooks },
    rules: {
      // 存量条件调用 Hook（FlowNode/ArtifactContent 等 14 处）待专项重构，暂降 warn
      "react-hooks/rules-of-hooks": "warn",
      "react-hooks/exhaustive-deps": "warn",
    },
  },
  {
    ...reactRefresh.configs.vite,
    files: ["**/*.tsx"],
    rules: {
      ...reactRefresh.configs.vite.rules,
      // 存量共享常量/工具导出待拆分文件，暂降 warn
      "react-refresh/only-export-components": "warn",
    },
  },
  {
    files: ["**/*.{ts,tsx}"],
    rules: {
      // 存量 unicode 正则问题（代理对/组合字符字符类）待专项修复，暂降 warn
      "no-misleading-character-class": "warn",
      // 存量债务降级为 warn：本次门禁 error 仅 ava-style 样式治理与确定性修复项
      "no-case-declarations": "warn",
      "no-useless-assignment": "warn",
      "preserve-caught-error": "warn",
      "@typescript-eslint/no-unused-vars": "warn",
    },
  },
  { files: ["*.config.js"], languageOptions: { globals: { ...globals.node } } },
);
