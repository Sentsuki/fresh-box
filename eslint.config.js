import js from '@eslint/js';
import prettier from 'eslint-config-prettier/flat';
import react from 'eslint-plugin-react';
import reactHooks from 'eslint-plugin-react-hooks';
import reactRefresh from 'eslint-plugin-react-refresh';
import globals from 'globals';
import tseslint from 'typescript-eslint';

export default [
  {
    ignores: [
      '**/dist/**',
      '**/dist-ssr/**',
      '**/node_modules/**',
      'src-tauri/**',
      // buf 生成的 protobuf 类型（pnpm gen:proto）——构建产物，不入库也不 lint
      'src/gen/**',
      '**/*.config.js',
    ],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  // React 推荐规则（含 JSX runtime 模式，无需手动 import React）
  react.configs.flat.recommended,
  react.configs.flat['jsx-runtime'],
  {
    files: ['**/*.{js,mjs,cjs,ts,tsx}'],
    languageOptions: {
      globals: {
        ...globals.browser,
        ...globals.node,
        __TAURI__: 'readonly',
        __TAURI_INVOKE__: 'readonly',
      },
      parserOptions: {
        ecmaVersion: 'latest',
        sourceType: 'module',
        ecmaFeatures: {
          jsx: true,
        },
      },
    },
    plugins: {
      'react-hooks': reactHooks,
      'react-refresh': reactRefresh,
    },
    settings: {
      react: {
        // 不能用 'detect'：eslint-plugin-react 7.x 检测版本时调用了 ESLint 10 已移除的
        // context.getFilename()，会直接崩溃。插件支持 ESLint 10 后可改回 'detect'。
        // 升级 React 大版本时记得同步这里。
        version: '19.3',
      },
    },
    rules: {
      // ── TypeScript ───────────────────────────────────────────
      '@typescript-eslint/no-unused-vars': [
        'warn',
        {
          argsIgnorePattern: '^_',
          varsIgnorePattern: '^_',
        },
      ],
      '@typescript-eslint/no-explicit-any': 'warn',
      '@typescript-eslint/explicit-module-boundary-types': 'off',
      '@typescript-eslint/no-non-null-assertion': 'warn',

      // ── 通用 JS ──────────────────────────────────────────────
      'no-console': process.env.NODE_ENV === 'production' ? 'warn' : 'off',
      'no-debugger': process.env.NODE_ENV === 'production' ? 'error' : 'off',
      'no-unsafe-finally': 'error',
      'no-unused-vars': 'off',
      'no-useless-assignment': 'off',
      'prefer-const': 'warn',
      'no-var': 'error',

      // ── React Hooks ──────────────────────────────────────────
      // 强制 Hooks 使用规则（必须在函数组件 / 自定义 Hook 顶层调用）
      'react-hooks/rules-of-hooks': 'error',
      // 依赖数组缺失或多余均警告
      'react-hooks/exhaustive-deps': 'warn',

      // ── React ────────────────────────────────────────────────
      // 使用新 JSX transform（React 17+），无需 import React
      'react/react-in-jsx-scope': 'off',
      'react/jsx-uses-react': 'off',
      // prop-types 对 TS 项目无意义，关闭
      'react/prop-types': 'off',
      // 禁止危险的 dangerouslySetInnerHTML（可按需改为 warn）
      'react/no-danger': 'warn',
      // 禁止在渲染中直接修改 state
      'react/no-direct-mutation-state': 'error',
      // 防止 key 缺失
      'react/jsx-key': ['error', { checkFragmentShorthand: true }],
      // 禁止 findDOMNode（已废弃）
      'react/no-find-dom-node': 'error',
      // 禁止字符串 ref（已废弃）
      'react/no-string-refs': 'error',
      // 防止渲染后访问 this.state（componentDidMount 等）
      'react/no-access-state-in-setstate': 'error',
      // 数组渲染使用稳定 key，禁止用 index（可按需改为 warn）
      'react/no-array-index-key': 'warn',
      // 自闭合标签风格统一
      'react/self-closing-comp': 'warn',

      // ── React Refresh（Vite HMR）────────────────────────────
      // 组件文件只导出组件，保证热更新正常工作
      'react-refresh/only-export-components': [
        'warn',
        { allowConstantExport: true },
      ],
    },
  },
  // ── 设计约定（见 src/styles/winui-tokens.css 开头）──────────────
  // 窗口透明 + Mica，下面几类写法在这里会出问题，交给 lint 拦住，别再
  // 靠一条按类名匹配的全局 CSS 覆盖（换组件库那条就悄悄失效了）。
  // 确有例外时就地 `// eslint-disable-next-line no-restricted-syntax` 并写明原因。
  {
    files: ['src/**/*.tsx'],
    ignores: ['src/**/*.test.tsx'],
    rules: {
      'no-restricted-syntax': [
        'error',
        ...designRule(
          String.raw`(^|[\s"'\x60:])(shadow(-(2xs|xs|sm|md|lg|xl|2xl|\[[^\]]*\]|\([^)]*\)))?|drop-shadow(-[\w\[\]()-]+)?)(?=$|[\s"'\x60])`,
          '不用外阴影（深浅主题都不用）：叠在 Mica 上会合成出光晕。用边框区分层次；内阴影 shadow-inner 可以。',
        ),
        ...designRule(
          String.raw`(^|[^&\w])#([0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![\w-])`,
          '不写十六进制颜色：用 winui-tokens.css 里的变量（--wb-*），深浅主题各自取值。',
        ),
        ...designRule(
          String.raw`(^|[\s"'\x60:])-?(bg|text|border(-[trblxyse])?|fill|stroke|ring|outline|from|via|to|divide|decoration|caret|accent)-(white|black|(slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3})(\x2f\d+)?(?=$|[\s"'\x60])`,
          '不用 Tailwind 调色板颜色（text-white、red-600 …）：用 --wb-* 变量；彩色底上的文字用 --wb-accent-fg / --wb-error-fg。',
        ),
      ],
    },
  },
  prettier,
];

/** 同一条正则同时查普通字符串（含 JSX 属性）和模板字符串里的片段。 */
function designRule(pattern, message) {
  return [
    { selector: `Literal[value=/${pattern}/]`, message },
    { selector: `TemplateElement[value.raw=/${pattern}/]`, message },
  ];
}