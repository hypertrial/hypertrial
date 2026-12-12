import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { expect, test } from 'vitest';

const uiRoot = fileURLToPath(new URL('../../packages/web/src/', import.meta.url));
const headings = /^(?:h[1-6]|caption|dt|legend|summary|th)$/;
const actions = /^(?:a|button|Link|NavLink)$/;
const displayHeadings = /(?:^|\s)(?:contract-detail-label|contract-signal-labels|field-label|readiness-indicator|side-label)(?=\s|$)/;
const dynamic = '\ufffc';
const lowercase = new Set('a an and as at but for from nor of or per the to via with'.split(' '));
// These can also be adverbs or particles, so their internal uppercase form needs editorial judgment.
const contextual = new Set('by down in into like near off on onto out over past so till up upon yet'.split(' '));
const brandCase = new Set(['iOS', 'macOS', 'npm', 'pnpm']);

function titleCaseIssues(label: string): string[] {
  const title = label.replace(/\([^()]*(?:\d|\ufffc)[^()]*\)\s*$/u, '');
  return title.split(/:\s+/).flatMap(part => {
    const words = part.match(/[\p{L}\p{N}]+(?:[’'][\p{L}\p{N}]+)*|\ufffc/gu) ?? [];
    return words.flatMap((word, index) => {
      if (!/^\p{L}/u.test(word) || brandCase.has(word)) return [];
      const boundary = index === 0 || index === words.length - 1;
      if (!boundary && lowercase.has(word.toLowerCase())) return word === word.toLowerCase() ? [] : [word];
      if (!boundary && contextual.has(word.toLowerCase())) return [];
      return /^\p{Ll}/u.test(word) ? [word] : [];
    });
  });
}

function combine(parts: readonly ts.Node[]): string[] {
  return parts.reduce<string[]>((joined, part) =>
    [...new Set(joined.flatMap(prefix => copyVariants(part).map(suffix => prefix + suffix)))], ['']);
}

function copyVariants(node: ts.Node | undefined): string[] {
  if (!node) return [dynamic];
  if (ts.isJsxText(node) || ts.isStringLiteralLike(node)) return [node.text];
  if (ts.isJsxExpression(node) || ts.isParenthesizedExpression(node)) return copyVariants(node.expression);
  if (ts.isJsxElement(node)) {
    const tag = node.openingElement.tagName.getText();
    return /^(?:code|kbd|svg)$/.test(tag) ? [dynamic] : combine(node.children);
  }
  if (ts.isJsxFragment(node)) return combine(node.children);
  if (ts.isJsxSelfClosingElement(node)) return [''];
  if (ts.isConditionalExpression(node)) return [...copyVariants(node.whenTrue), ...copyVariants(node.whenFalse)];
  if (ts.isTemplateExpression(node)) return [node.head.text + node.templateSpans.map(span => dynamic + span.literal.text).join('')];
  if (ts.isBinaryExpression(node)) {
    const operator = node.operatorToken.kind;
    if (operator === ts.SyntaxKind.PlusToken) return combine([node.left, node.right]);
    if (operator === ts.SyntaxKind.AmpersandAmpersandToken) return copyVariants(node.right);
    if (operator === ts.SyntaxKind.BarBarToken || operator === ts.SyntaxKind.QuestionQuestionToken) {
      return [...copyVariants(node.left), ...copyVariants(node.right)];
    }
  }
  return [dynamic];
}

function findCopyIssues(path: string, contents: string): string[] {
  const source = ts.createSourceFile(path, contents, ts.ScriptTarget.Latest, true);
  const issues: string[] = [];
  function report(node: ts.Node, variants: string[]) {
    for (const raw of new Set(variants)) {
      const label = raw.trim().replace(/\s+/g, ' ');
      const words = titleCaseIssues(label);
      if (!words.length) continue;
      const { line } = source.getLineAndCharacterOfPosition(node.getStart(source));
      issues.push(`${path}:${line + 1} "${label}" (${words.join(', ')})`);
    }
  }
  function visit(node: ts.Node) {
    if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node)) {
      const opening = ts.isJsxElement(node) ? node.openingElement : node;
      const tag = opening.tagName.getText();
      const attributes = opening.attributes.properties.filter(ts.isJsxAttribute);
      const attr = (name: string) => attributes.find(item => item.name.getText() === name)?.initializer;
      const hasRole = (role: string) => copyVariants(attr('role')).includes(role);
      const isAction = actions.test(tag) || hasRole('button') || hasRole('tab');
      if (ts.isJsxElement(node) && (headings.test(tag) || isAction || hasRole('heading') || copyVariants(attr('className')).some(classes => displayHeadings.test(classes)))) {
        report(opening, combine(node.children));
      }
      if (isAction || copyVariants(attr('type')).some(type => tag === 'input' && /^(?:button|reset|submit)$/.test(type))) {
        for (const name of ['aria-label', 'title', ...(tag === 'input' ? ['value'] : [])]) report(opening, copyVariants(attr(name)));
      }
      if (tag === 'Dialog' || tag === 'Empty') report(opening, copyVariants(attr('title')));
    }
    if (ts.isPropertyAssignment(node) && node.name.getText() === 'label') {
      report(node, copyVariants(node.initializer));
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
  return issues;
}

test('checks Chicago title case in headings and buttons without rewriting external text', () => {
  const examples = "const bad = <><h1>Office work</h1><button>Back To Board</button><Dialog title={saved ? 'Review contract' : 'Jump To'}/><button aria-label='Send message'/><th>Next action</th></>;";
  expect(findCopyIssues('example.tsx', examples)).toHaveLength(5);
  const correct = "const good = <><h1>Work Without a Delay</h1><button>Back to Board</button><Dialog title={saved ? 'Review Contract' : 'Jump To'}/><h1>{task.title}</h1><summary><code>.hypertrial/contract.json</code></summary><p>Read this message.</p></>;";
  expect(findCopyIssues('example.tsx', correct)).toEqual([]);
});

test('Duke-authored headings and actions use Chicago title case', () => {
  const issues = readdirSync(uiRoot, { recursive: true, withFileTypes: true })
    .filter(file => file.isFile() && /\.tsx?$/.test(file.name) && !/\.(?:test|spec)\.tsx?$/.test(file.name))
    .flatMap(file => {
      const path = join(file.parentPath, file.name);
      return findCopyIssues(path, readFileSync(path, 'utf8'));
    });
  expect(issues, issues.join('\n')).toEqual([]);
});
