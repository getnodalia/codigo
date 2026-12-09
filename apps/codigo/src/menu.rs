// SPDX-License-Identifier: MIT OR Apache-2.0
//! The menus Código shows in the desktop's top bar (the Linux global menu), as (label, id)
//! pairs generated from the command table. `-` is a separator. Every id is a command id, except
//! [`UPDATES`].

use codigo_engine::Cmd;

use crate::i18n::tr;

pub type Entry = (&'static str, &'static str);

/// "Check for updates…", the one menu item that is not a command.
pub const UPDATES: &str = "app.updates";

const SEP: Entry = ("-", "");

fn items(cmds: &[Option<Cmd>]) -> Vec<Entry> {
    cmds.iter()
        .map(|c| match c {
            Some(c) => (tr(c.label()), c.id()),
            None => SEP,
        })
        .collect()
}

pub fn tree() -> Vec<(&'static str, Vec<Entry>)> {
    use Cmd::*;
    let some = Some;
    let mut app = items(&[
        some(About),
        None,
        some(Preferences),
        some(KeyboardShortcuts),
        some(EditKeybindings),
    ]);
    app.push((tr("Check for updates…"), UPDATES));
    app.push(SEP);
    app.push((tr(Quit.label()), Quit.id()));
    vec![
        ("Código", app),
        (
            tr("File"),
            items(&[
                some(NewFile),
                some(OpenFile),
                some(OpenFolder),
                None,
                some(Save),
                some(SaveAs),
                some(SaveAll),
                None,
                some(CloseTab),
                some(CloseAllTabs),
                some(ReopenClosedTab),
                some(OpenRecent),
                some(CopyFilePath),
                some(CopyRelativePath),
                some(ReopenWithEncoding),
                some(SaveWithEncoding),
            ]),
        ),
        (
            tr("Edit"),
            items(&[
                some(Undo),
                some(Redo),
                None,
                some(Cut),
                some(Copy),
                some(Paste),
                None,
                some(Find),
                some(Replace),
                some(FindInProject),
                None,
                some(ToggleLineComment),
                some(Indent),
                some(Outdent),
                None,
                some(MoveLineUp),
                some(MoveLineDown),
                some(DuplicateLineUp),
                some(DuplicateLineDown),
                some(DeleteLine),
                some(JoinLines),
                None,
                some(UpperCase),
                some(LowerCase),
                some(TitleCase),
                some(SortLinesAscending),
                some(SortLinesDescending),
                some(ReverseLines),
                some(RemoveDuplicateLines),
                some(TransposeCharacters),
                None,
                some(ConvertToLf),
                some(ConvertToCrlf),
                some(IndentWithSpaces),
                some(IndentWithTabs),
                None,
                some(TriggerCompletion),
                some(RenameSymbol),
                some(FormatDocument),
                some(QuickFix),
                some(EditSnippets),
            ]),
        ),
        (
            tr("Selection"),
            items(&[
                some(SelectAll),
                some(SelectLine),
                None,
                some(SelectNextOccurrence),
                some(SelectAllOccurrences),
                None,
                some(AddCursorAbove),
                some(AddCursorBelow),
                None,
                some(ExpandSelection),
                some(ShrinkSelection),
            ]),
        ),
        (
            tr("View"),
            items(&[
                some(CommandPalette),
                None,
                some(ToggleSidebar),
                some(ToggleAssistant),
                some(ToggleTerminal),
                some(NewTerminal),
                some(CloseTerminal),
                some(ShowProblems),
                some(ShowDebug),
                some(ToggleSplit),
                some(ToggleWordWrap),
                some(ToggleWhitespace),
                some(ToggleMinimap),
                None,
                some(Fold),
                some(Unfold),
                some(FoldAll),
                some(UnfoldAll),
                None,
                some(ZoomIn),
                some(ZoomOut),
                some(ZoomReset),
            ]),
        ),
        (
            tr("Go"),
            items(&[
                some(QuickOpen),
                some(GoToLine),
                some(GoToSymbol),
                some(GoToDefinition),
                some(FindReferences),
                some(GoToTypeDefinition),
                some(GoToImplementation),
                None,
                some(NextProblem),
                some(PreviousProblem),
                some(GoToBracket),
                some(ShowHover),
                some(ShowSignature),
                None,
                some(GoBack),
                some(GoForward),
                some(NextTab),
                some(PreviousTab),
            ]),
        ),
        (
            tr("Run"),
            items(&[
                some(RunProject),
                some(StopRun),
                None,
                some(StartDebugging),
                some(StopDebugging),
                some(DebugContinue),
                some(DebugStepOver),
                some(DebugStepInto),
                some(DebugStepOut),
                some(ToggleBreakpoint),
                some(EditBreakpoint),
                None,
                some(BuildProject),
                some(TestProject),
                some(CheckProject),
                None,
                some(AnalyzeProject),
            ]),
        ),
        (
            tr("Git"),
            items(&[
                some(GitShow),
                some(GitSwitchBranch),
                some(GitMerge),
                some(GitMergeAbort),
                None,
                some(GitStash),
                some(GitStashPop),
                None,
                some(GitToggleBlame),
                None,
                some(GitStageAll),
                some(GitCommit),
                None,
                some(GitFetch),
                some(GitPull),
                some(GitPush),
            ]),
        ),
        (
            tr("GitHub"),
            items(&[
                some(CloneRepository),
                some(GitHubShow),
                some(GitHubCreatePull),
                None,
                some(GitHubSignIn),
                some(GitHubSignInCli),
                some(GitHubSignOut),
                some(GitHubRefresh),
            ]),
        ),
        (
            tr("GitLab"),
            items(&[
                some(GitLabClone),
                some(GitLabShow),
                some(GitLabCreateMergeRequest),
                None,
                some(GitLabSignIn),
                some(GitLabSignOut),
                some(GitLabRefresh),
            ]),
        ),
        (
            tr("Assistant"),
            items(&[
                some(AiShow),
                None,
                some(AiExplain),
                some(AiFix),
                some(AiRefactor),
                some(AiDocument),
                some(AiTest),
                None,
                some(AiEdit),
                some(AiSuggest),
                some(AiCommitMessage),
                some(AiReviewChanges),
                some(AiFixOutput),
                some(AiSettings),
            ]),
        ),
        (tr("Nodalia"), items(&[some(NewNodaliaApp)])),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_id_is_a_command_or_the_update_check() {
        for (_, entries) in tree() {
            for (label, id) in entries {
                if label != "-" {
                    assert!(id == UPDATES || Cmd::from_id(id).is_some(), "{id}");
                }
            }
        }
    }

    #[test]
    fn no_command_is_listed_twice() {
        let mut seen = std::collections::HashSet::new();
        for (_, entries) in tree() {
            for (label, id) in entries {
                if label != "-" {
                    assert!(seen.insert(id), "{id} appears twice");
                }
            }
        }
    }
}
