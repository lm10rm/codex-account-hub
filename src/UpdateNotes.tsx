import { memo, type ReactNode } from "react";
import { Lexer, type Token, type Tokens } from "marked";

function renderCells(cells: Tokens.TableCell[]) {
  return cells.map((cell, index) => {
    const Cell = cell.header ? "th" : "td";
    return <Cell key={index}>{cell.tokens.map(renderToken)}</Cell>;
  });
}

// Release notes are unsigned. Only create local formatting elements, never HTML,
// resource URLs, event handlers or interactive controls from the manifest.
function renderToken(token: Token, key: number): ReactNode {
  const children = "tokens" in token ? token.tokens?.map(renderToken) : null;
  switch (token.type) {
    case "paragraph": return <p key={key}>{children}</p>;
    case "heading": return <h4 key={key}>{children}</h4>;
    case "list":
      return token.ordered
        ? <ol key={key} start={token.start === "" ? undefined : token.start}>{token.items.map(renderToken)}</ol>
        : <ul key={key}>{token.items.map(renderToken)}</ul>;
    case "list_item": return <li key={key}>{children}</li>;
    case "checkbox": return token.checked ? "☑ " : "☐ ";
    case "strong": return <strong key={key}>{children}</strong>;
    case "em": return <em key={key}>{children}</em>;
    case "del": return <del key={key}>{children}</del>;
    case "codespan": return <code key={key}>{token.text}</code>;
    case "code": return <pre key={key}><code>{token.text}</code></pre>;
    case "blockquote": return <blockquote key={key}>{children}</blockquote>;
    case "br": return <br key={key} />;
    case "hr": return <hr key={key} />;
    case "table":
      return (
        <table key={key}>
          <thead><tr>{renderCells(token.header)}</tr></thead>
          <tbody>{token.rows.map((row: Tokens.TableCell[], i: number) => (
            <tr key={i}>{renderCells(row)}</tr>
          ))}</tbody>
        </table>
      );
    case "link":
    case "image":
    case "text":
    case "escape": return children ?? token.text;
    default: return null;
  }
}

export const UpdateNotes = memo(function UpdateNotes({ notes }: { notes: string }) {
  let body: ReactNode;
  try {
    body = Lexer.lex(notes, { gfm: true, breaks: true }).map(renderToken);
  } catch {
    // A malformed note must not prevent the user from dismissing an update.
    body = <pre>{notes}</pre>;
  }
  return (
    <section className="update-notes">
      <h3>本次更新</h3>
      {body}
    </section>
  );
});
