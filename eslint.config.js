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
