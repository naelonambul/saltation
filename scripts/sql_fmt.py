#!/usr/bin/env python3
import argparse
import difflib
import logging
import os
from pathlib import Path
import re
import sys
import unicodedata
from dataclasses import dataclass


TOKEN = re.compile(
    r"--[^\r\n]*|/\*[\s\S]*?\*/|(?:n?q)'[^\s]|n?'(?:''|[^'])*'|"
    r'"(?:""|[^"])*"|:(?:"(?:""|[^"])*"|[\w$#]+)|&&?[\w$#]+\.?|'
    r'(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:e[+-]?[0-9]+)?[fd]?(?![\w$#])|'
    r'[\w$#]+|>=|<=|<>|!=|\^=|~=|\|\||:=|=>|\.\.|<<|>>|\S',
    re.IGNORECASE,
)
WORD = re.compile(r'[\w$#]+')
SKIP_DIRS = {'.git', 'target', '__pycache__'}
DML = {'SELECT', 'WITH', 'UPDATE', 'INSERT', 'DELETE'}
SCRIPT_LINE = re.compile(
    r'(?im)^ *(?:/ *$|@|(?:prompt|spool|whenever|define|undefine|rem|exit|connect|'
    r'accept|column|variable|execute|host|show|start|run|print)\b|'
    r'set +[a-z][a-z0-9_]* +(?:[^= \n]|$))'
)
HEADER = re.compile(r'(?:[ \t]*(?:--[^\n]*)?\n)*')
CLAUSES = tuple(tuple(keyword.split()) for keyword in (
    'INNER JOIN', 'LEFT OUTER JOIN', 'RIGHT OUTER JOIN', 'FULL OUTER JOIN',
    'LEFT JOIN', 'RIGHT JOIN', 'FULL JOIN', 'CROSS JOIN', 'JOIN', 'ON',
    'SELECT', 'FROM', 'WHERE', 'AND', 'OR', 'GROUP BY', 'HAVING',
    'ORDER BY', 'FETCH', 'OFFSET', 'FOR UPDATE', 'UNION ALL', 'UNION', 'INTERSECT', 'MINUS',
))
LIST_CLAUSES = {'SELECT', 'FROM', 'GROUP BY', 'ORDER BY', 'SET'}
TRUE_PREDICATE = ('1', '=', '1')
WHERE_PREFIX = TRUE_PREDICATE + ('AND',)


@dataclass
class Token:
    text: str
    gap: str
    children: list | None = None

    @property
    def key(self):
        return self.text.upper()


def lex(sql):
    end = 0
    while match := TOKEN.search(sql, end):
        value = match[0]
        stop = match.end()
        if value.lower().startswith(("q'", "nq'")):
            delimiter = value[-1]
            close = {'[': ']', '{': '}', '(': ')', '<': '>'}.get(delimiter, delimiter) + "'"
            closing = sql.find(close, stop)
            if closing < 0:
                raise ValueError('Unclosed alternative string literal')
            stop = closing + len(close)
            value = sql[match.start():stop]
        yield Token(value, sql[end:match.start()])
        end = stop


def simple_upper(char):
    upper = char.upper()
    return upper if len(upper) == 1 else char


def verify_token_equivalence(before: str, after: str) -> None:
    def signature(sql):
        for token in lex(sql):
            value = token.text
            if WORD.fullmatch(value) and not value[0].isdigit():
                value = ''.join(simple_upper(char) for char in value)
            yield value

    original = tuple(signature(before))
    formatted = tuple(signature(after))
    position = 0
    inserted = False
    for index, value in enumerate(original):
        if position == len(formatted) or value != formatted[position]:
            raise ValueError(f'SQL token {index + 1} differs')
        position += 1
        if (value == 'WHERE'
                and original[index + 1:index + 5] != WHERE_PREFIX
                and formatted[position:position + 4] == WHERE_PREFIX):
            position += 4
            inserted = True
    if position != len(formatted):
        raise ValueError(f'SQL token {len(original) + 1} differs')
    if inserted and formatted != tuple(signature(render_sql(normalize_sql(before)))):
        raise ValueError('Unexpected WHERE 1=1 insertion')


def tokenize(sql):
    stack = [[]]
    for token in lex(sql):
        if token.text == ')':
            if len(stack) == 1:
                raise ValueError('Unmatched closing parenthesis')
            stack.pop()
            continue
        stack[-1].append(token)
        if token.text == '(':
            token.children = []
            stack.append(token.children)
    if len(stack) != 1:
        raise ValueError('Unclosed parenthesis')
    return stack[0]


def width(value):
    return sum(0 if unicodedata.category(char) in {'Mn', 'Me', 'Cf'} else
               2 if unicodedata.east_asian_width(char) in {'F', 'W'} else 1
               for char in value)


def inline(tokens, column, *, lists=False, padding=None):
    result = ''
    previous = None
    for index, token in enumerate(tokens):
        if padding is not None and index == padding[0]:
            result += ' ' * padding[1]
        elif previous is not None:
            if previous.text.startswith('--'):
                result += '\n' + ' ' * column
            elif token.text.startswith('--') and '\n' in token.gap:
                result += '\n' + ' ' * column
            elif token.text not in {',', ';', '.'} and previous.text != '.':
                if token.gap or previous.text == ',':
                    result += ' '
        if token.children is None:
            result += token.text
        elif query_start(token.children):
            offset = width(result.rsplit('\n', 1)[-1])
            if '\n' not in result:
                offset += column
            result += '(' + query(token.children, offset + 1).lstrip(' ') + '\n'
            result += ' ' * offset + ')'
        else:
            offset = width(result.rsplit('\n', 1)[-1])
            if '\n' not in result:
                offset += column
            if lists:
                items = split_items(token.children)
                if len(items) > 1:
                    body = ('\n' + ' ' * (offset - 1) + ', ').join(
                        inline(item, offset + 1) for item in items
                    )
                    result += '(' + body + '\n' + ' ' * offset + ')'
                    previous = token
                    continue
            body = inline(token.children, offset + 1)
            result += '(' + body
            if token.children and token.children[-1].text.startswith('--'):
                result += '\n' + ' ' * offset
            result += ')'
        previous = token
    return result


def query_start(tokens):
    return next((token.key for token in tokens
                 if not token.text.startswith(('--', '/*'))), '') in {'SELECT', 'WITH'}


def split_items(tokens):
    items = [[]]
    for token in tokens:
        if token.text == ',':
            items.append([])
        else:
            items[-1].append(token)
    return items


def operator_padding(items, column, operators):
    positions = {}
    for item_index, item in enumerate(items):
        case_depth = 0
        for index, token in enumerate(item):
            if token.key == 'CASE':
                case_depth += 1
            elif token.key == 'END' and case_depth:
                case_depth -= 1
            if case_depth or token.key not in operators:
                continue
            if token.key in {'IN', 'LIKE'} and index and item[index - 1].key == 'NOT':
                index -= 1
            if first_code_index(item[:index]) < index:
                lhs = inline(item[:index], column)
                if '\n' not in lhs and not item[index - 1].text.startswith('--'):
                    positions[item_index] = (index, width(lhs))
            break
    if len(positions) < 2:
        return {}
    offset = max(lhs_width for _, lhs_width in positions.values()) + 1
    return {item_index: (index, offset - lhs_width)
            for item_index, (index, lhs_width) in positions.items()}


def clause_lines(keyword, tokens, base, gutter, padding=None):
    column = base + gutter
    items = split_items(tokens) if keyword in LIST_CLAUSES else [tokens]
    expressions = []
    for index, item in enumerate(items):
        alias_index = next((i for i, token in enumerate(item)
                            if token.key == 'AS' and 0 < i < len(item) - 1), len(item))
        if keyword != 'SELECT':
            alias_index = len(item)
        expression = inline(item[:alias_index], column,
                            lists=keyword in {'INSERT', 'INSERT INTO', 'VALUES'},
                            padding=padding.get(index) if padding else None)
        if alias_index < len(item) and item[alias_index - 1].text.startswith('--'):
            expression += '\n' + ' ' * column
        expressions.append((expression, item[alias_index + 1:]))
    as_offset = max(width(expr.rsplit('\n', 1)[-1]) - (column if '\n' in expr else 0)
                    for expr, _ in expressions) + 1
    lines = []
    for i, (expression, alias) in enumerate(expressions):
        prefix = (' ' * base + keyword.ljust(gutter) if i == 0
                  else ' ' * (column - 2) + ', ')
        if alias:
            last_width = width(expression.rsplit('\n', 1)[-1])
            if '\n' in expression:
                last_width -= column
            expression += ' ' * (as_offset - last_width) + 'AS '
            expression += inline(alias, column + as_offset + 3)
        lines.append(prefix + expression if expression else prefix.rstrip())
    return lines


def select_lines(tokens, base, clauses=CLAUSES):
    blocks = [[]]
    clause = None
    previous_match = None
    case_depth = 0
    between = False
    i = 0
    while i < len(tokens):
        token = tokens[i]
        if token.key == 'CASE':
            case_depth += 1
        elif token.key == 'END' and case_depth:
            case_depth -= 1
        skip_and = token.key == 'AND' and between
        if not case_depth and (token.key == 'BETWEEN' or skip_and):
            between = not between
        match = None
        if not case_depth and not skip_and:
            match = next((words for words in clauses if
                          tuple(t.key for t in tokens[i:i + len(words)]) == words), None)
        if match:
            if match == ('SELECT',) and blocks[-1]:
                blocks.append([])
            if match[-1] == 'JOIN' and previous_match == ('FROM',):
                clause.extend(Token(word, ' ') for word in match)
            else:
                clause = []
                blocks[-1].append((' '.join(match), clause))
            previous_match = match
            i += len(match)
        else:
            if clause is None:
                return [' ' * base + inline(tokens, base)]
            clause.append(token)
            i += 1
    lines = []
    for block in blocks:
        for index, (key, body) in enumerate(block):
            if key != 'WHERE':
                continue
            end = index + 1
            while end < len(block) and block[end][0] == 'AND':
                end += 1
            if (end > index + 1 and (end == len(block) or block[end][0] != 'OR')
                    and tuple(token.text for token in body
                              if not token.text.startswith(('--', '/*'))) != TRUE_PREDICATE
                    and not any(token.key in {'CONNECT', 'START', 'MODEL'}
                                for _, predicate in block[index:end]
                                for token in predicate)):
                block[index:index + 1] = [
                    ('WHERE', [Token(value, '') for value in TRUE_PREDICATE]),
                    ('AND', body),
                ]
            break
        compact_where = next((i for i, (key, body) in enumerate(block)
                              if key == 'WHERE'
                              and tuple(token.text for token in body) == TRUE_PREDICATE), None)
        gutter = max(9, max((len(key) + 1 for key, _ in block), default=0))
        groups = [split_items(body) if key == 'SET' else [body]
                  if key in {'ON', 'WHERE', 'AND', 'OR'} and i != compact_where else []
                  for i, (key, body) in enumerate(block)]
        padding = operator_padding([item for group in groups for item in group], base + gutter,
                                   {'=', '>=', '<=', '<>', '!=', '>', '<',
                                    'IS', 'IN', 'LIKE', 'BETWEEN'})
        offset = 0
        for i, ((key, body), group) in enumerate(zip(block, groups)):
            if i == compact_where:
                lines.append(' ' * base + key.ljust(gutter) + '1=1')
                continue
            clause_padding = {i: padding.get(offset + i) for i in range(len(group))}
            lines.extend(clause_lines(key, body, base, gutter, clause_padding))
            offset += len(group)
    return lines


def query(tokens, base):
    lines = []
    while tokens and tokens[0].text.startswith(('--', '/*')):
        lines.append(' ' * base + tokens[0].text)
        tokens = tokens[1:]
    if tokens and tokens[0].key == 'WITH':
        start = 0
        i = 1
        while i + 1 < len(tokens):
            if tokens[i].key == 'AS' and tokens[i + 1].children is not None:
                children = tokens[i + 1].children
                if not query_start(children):
                    break
                header = inline(tokens[start:i], base)
                if start == 0:
                    header = 'WITH' + header[4:]
                separator = '\n' + ' ' * base if tokens[i - 1].text.startswith('--') else ' '
                lines.append(' ' * base + header + separator + 'AS')
                indent = ' ' * (base + 4)
                lines.append(indent + '(' + query(children, base + 5).lstrip(' '))
                lines.append(indent + ')')
                i += 2
                if i == len(tokens) or tokens[i].text != ',':
                    tokens = tokens[i:]
                    break
                start = i
            i += 1
    lines.extend(select_lines(tokens, base))
    return '\n'.join(lines)


def first_code_index(tokens):
    return next((index for index, token in enumerate(tokens)
                 if not token.text.startswith(('--', '/*'))), len(tokens))


def format_statement(tokens):
    start = first_code_index(tokens)
    prefix = ''.join(token.text + '\n' for token in tokens[:start])
    tokens = tokens[start:]
    if not tokens:
        return prefix.removesuffix('\n')
    kind = tokens[0].key
    if kind in {'SELECT', 'WITH'}:
        return prefix + query(tokens, 0)
    end = len(tokens)
    if kind == 'INSERT':
        if len(tokens) > 1 and tokens[1].key in {'ALL', 'FIRST'}:
            raise ValueError('Multitable INSERT')
        clauses = ('INSERT INTO', 'INSERT', 'VALUES', 'RETURNING', 'INTO')
        end = next((i for i, token in enumerate(tokens) if token.key in {'SELECT', 'WITH'}), end)
    else:
        clauses = ('UPDATE', 'SET', 'DELETE FROM', 'DELETE', 'FROM', 'WHERE',
                   'AND', 'OR', 'RETURNING', 'INTO')
    lines = select_lines(tokens[:end], 0, tuple(tuple(key.split()) for key in clauses))
    if end < len(tokens):
        lines.append(query(tokens[end:], 0))
    return prefix + '\n'.join(lines)


def normalize_sql(sql: str) -> str:
    parts = []
    for token in lex(sql):
        gap = token.gap.replace('\r\n', '\n').replace('\r', '\n').expandtabs(4)
        parts.extend((re.sub(r' +(?=\n)', '', gap), token.text))
    return ''.join(parts) + '\n'


def render_sql(normalized):
    header = HEADER.match(normalized)[0]
    body = normalized[len(header):]
    first = next((token for token in lex(body) if not token.text.startswith(('--', '/*'))), None)
    if not first or first.key not in DML or SCRIPT_LINE.search(body):
        return normalized
    tokens = tokenize(body)
    parts = []
    start = 0
    for index, token in enumerate(tokens):
        if token.text == ';':
            parts.append(tokens[start:index])
            start = index + 1
    if start < len(tokens):
        parts.append(tokens[start:])
    rendered = []
    for index, part in enumerate(parts):
        code = first_code_index(part)
        terminated = index < len(parts) - 1 or start == len(tokens)
        if code == len(part):
            if terminated:
                return normalized
        elif part[code].key not in DML:
            return normalized
        rendered.append(format_statement(part) + ('\n;\n' if terminated else '\n'))
    return header + ''.join(rendered)


def format_sql(sql: str, *, source: str = '<input>') -> str:
    normalized = normalize_sql(sql)
    verify_token_equivalence(sql, normalized)
    try:
        output = render_sql(normalized)
        verify_token_equivalence(sql, output)
        return output
    except (ValueError, RecursionError) as error:
        logging.warning('%s: using whitespace normalization: %s', source, error)
    return normalized


def sql_paths(paths):
    files = set()
    for path in paths:
        if path.is_symlink() or SKIP_DIRS.intersection(path.resolve().parts):
            continue
        if path.is_dir():
            for root, dirs, names in os.walk(path, followlinks=False):
                dirs[:] = [name for name in dirs if name not in SKIP_DIRS]
                for name in names:
                    candidate = Path(root) / name
                    if candidate.suffix.lower() == '.sql' and not candidate.is_symlink() and candidate.is_file():
                        files.add(candidate.resolve())
        elif path.is_file():
            if path.suffix.lower() == '.sql':
                files.add(path.resolve())
        else:
            raise FileNotFoundError(path)
    return sorted(files)


def main():
    parser = argparse.ArgumentParser(description='Format Oracle SQL with a left-aligned keyword gutter.')
    modes = parser.add_mutually_exclusive_group(required=True)
    for mode in ('check', 'fix', 'diff'):
        modes.add_argument('--' + mode, action='store_true')
    parser.add_argument('files', nargs='+', type=Path)
    args = parser.parse_args()
    changed = 0
    errors = False
    try:
        files = sql_paths(args.files)
    except OSError as error:
        parser.error(str(error))
    for path in files:
        try:
            original = path.read_bytes().decode('utf-8')
            formatted = format_sql(original, source=str(path))
            if args.fix and original != formatted:
                path.write_bytes(formatted.encode('utf-8'))
        except (OSError, ValueError) as error:
            logging.error('%s: %s', path, error)
            errors = True
            continue
        if original == formatted:
            continue
        changed += 1
        if args.diff:
            for line in difflib.unified_diff(original.splitlines(keepends=True),
                                             formatted.splitlines(keepends=True),
                                             str(path), str(path) + ' (formatted)'):
                sys.stdout.write(line)
                if not line.endswith('\n'):
                    sys.stdout.write('\n\\ No newline at end of file\n')
        if args.check:
            index = next((i for i, (a, b) in enumerate(zip(original, formatted)) if a != b),
                         min(len(original), len(formatted)))
            line = original.count('\n', 0, index) + 1
            column = index - original.rfind('\n', 0, index)
            print(f'{path}:{line}:{column}: first formatting mismatch')
    if args.fix:
        print(f'Reformatted {changed} of {len(files)} file(s).')
    return 2 if errors else int(args.check and changed > 0)


if __name__ == '__main__':
    sys.exit(main())
