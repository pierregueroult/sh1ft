// Conventional commits, see AGENTS.md: mandatory scope from the closed list
// below, 72 characters for the whole header, lower case except acronyms.
module.exports = {
    extends: ['@commitlint/config-conventional'],
    rules: {
        'type-enum': [
            2,
            'always',
            ['feat', 'fix', 'perf', 'refactor', 'style', 'chore', 'docs', 'test', 'build', 'ci', 'revert'],
        ],
        'scope-empty': [2, 'never'],
        'scope-enum': [2, 'always', ['runtime', 'terminal', 'ui', 'context', 'deps', 'repo']],
        'header-max-length': [2, 'always', 72],
        'subject-case': [2, 'never', ['sentence-case', 'start-case', 'pascal-case', 'upper-case']],
        'subject-full-stop': [2, 'never', '.'],
        'body-max-line-length': [0],
        'footer-max-line-length': [0],
    },
};
