// ESLint flat config for the helper extension (development only; the
// package ships just metadata.json and extension.js). `make ext-lint`.
export default [
    {
        files: ['**/*.js'],
        languageOptions: {
            ecmaVersion: 2024,
            sourceType: 'module',
            globals: {global: 'readonly', console: 'readonly', log: 'readonly', logError: 'readonly'},
        },
        rules: {
            'no-undef': 'error',
            'no-unused-vars': ['error', {argsIgnorePattern: '^_', varsIgnorePattern: '^_'}],
            'no-dupe-class-members': 'error',
            'no-unreachable': 'error',
            'prefer-const': 'error',
            'no-var': 'error',
            'eqeqeq': ['error', 'smart'],
            'indent': ['error', 4],
            'quotes': ['error', 'single', {avoidEscape: true}],
            'semi': ['error', 'always'],
            'comma-dangle': ['error', 'always-multiline'],
            'object-curly-spacing': ['error', 'never'],
        },
    },
];
