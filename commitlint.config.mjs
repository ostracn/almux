export default {
  extends: ['@commitlint/config-conventional'],
  rules: { 'header-max-length': [2, 'always', 100] },
  // almnc's inspector commits its regression tests under this exact header
  ignores: [(message) => /^Inspector regression tests$/m.test(message)],
};
