import js from '@eslint/js';

export default [
  {
    ignores: [
      'dist/**',
      'target/**',
      'desktop/gen/**',
      '.zcode/**',
      '.cache/**',
      'vendor/**',
      'desktop/native-runtime/**',
    ],
  },
  js.configs.recommended,
  {
    files: ['crates/vnt-mobile-ui/assets/**/*.js'],
    languageOptions: {
      globals: {
        document: 'readonly',
        Event: 'readonly',
        HTMLInputElement: 'readonly',
        MutationObserver: 'readonly',
        queueMicrotask: 'readonly',
        ResizeObserver: 'readonly',
        window: 'readonly',
      },
    },
  },
  {
    files: ['scripts/**/*.mjs', '.agents/skills/vnt-remote-control/scripts/**/*.mjs'],
    languageOptions: {
      globals: {
        Buffer: 'readonly',
        URL: 'readonly',
        console: 'readonly',
        process: 'readonly',
      },
    },
  },
];
