const vscode = require('vscode'), path = require('path');
const wait = ms => new Promise(r => setTimeout(r, ms));
exports.activate = () => {};
exports.run = async () => {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const save = vscode.extensions.getExtension('emeraldwalk.runonsave');
  if (!save) throw new Error('Run on Save is not there');
  await save.activate(); await wait(2000);
  for (const [name, text] of [['a.ts', 'saved by the editor\n'], ['my folder/b c.ts', 'saved with spaces\n'], ['a.ts', 'saved again\n']]) {
    const doc = await vscode.workspace.openTextDocument(path.join(root, name));
    const edit = new vscode.WorkspaceEdit();
    edit.replace(doc.uri, new vscode.Range(0, 0, doc.lineCount, 0), text);
    await vscode.workspace.applyEdit(edit);
    if (!await doc.save()) throw new Error('not saved');
    await wait(4000);
  }
};
