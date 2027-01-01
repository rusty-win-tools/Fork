using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly Border inspectionEmpty = new();
    private readonly TextBlock inspection = PathText("");
    private readonly Expander inspectionFacts = new()
    {
        Header = "Original, working copy and base", HorizontalAlignment = HorizontalAlignment.Stretch,
        HorizontalContentAlignment = HorizontalAlignment.Stretch
    };
    private readonly StackPanel inspector = new() { Visibility = Visibility.Collapsed, Spacing = 8 };
    private readonly ListView lines = new() { Height = 320 };
    private readonly TextBlock lineRange = PathText("");
    private readonly TextBlock[] fullLine = [PathText(""), PathText("")];
    private readonly ScrollViewer lineDetails = new() { MaxHeight = 170, Visibility = Visibility.Collapsed };
    private readonly Border blockTools = new();
    private readonly Border lineTools = new();
    private readonly Button previousLines = new() { Content = "Previous lines" };
    private readonly Button nextLines = new() { Content = "Next lines" };
    private readonly Slider column = new() { Minimum = 1, Maximum = 2, Value = 1, StepFrequency = 1 };
    private readonly TextBlock columnNumber = PathText("Column 1");
    private readonly Border columnControl = new();
    private readonly DispatcherTimer columnDelay = new() { Interval = TimeSpan.FromMilliseconds(160) };
    private readonly StackPanel pathActions = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly CheckBox inspectCheck = new() { Content = "Include this path" };
    private readonly ComboBox inspectDirection = new() { Items = { "Copy → Original", "Original → Copy" }, SelectedIndex = 0 };
    private int inspected = -1;
    private int lineCount, firstLine, block;
    private int[] blocks = [];
    private JsonElement[] visibleLines = [];

    private Grid InspectPage()
    {
        AutomationProperties.SetName(lines, "Original and working copy lines");
        AutomationProperties.SetName(column, "First visible column");
        AutomationProperties.SetName(inspectDirection, "Merge direction for all included paths");
        inspectDirection.SelectionChanged += (_, _) =>
        {
            if (direction.SelectedIndex != inspectDirection.SelectedIndex) direction.SelectedIndex = inspectDirection.SelectedIndex;
        };
        inspectCheck.Click += (_, _) =>
        {
            if (inspected < 0) return;
            if (inspectCheck.IsChecked == true) selected.Add(inspected);
            else selected.Remove(inspected);
            InvalidateMerge();
            DisplayChanges();
        };
        inspectionEmpty.Child = RustyUi.Empty("\uE8A1", "No path selected", "Select a path on Changes to inspect both versions and the saved base.");
        pathActions.Children.Add(inspection);
        pathActions.Children.Add(RustyUi.Pair(
            RustyUi.Toolbar(ActionButton("Previous path", () => Adjacent(true)), ActionButton("Next path", () => Adjacent(false)), inspectCheck),
            RustyUi.Toolbar(inspectDirection, Local("Clear checks", ClearSelection), ActionButton("Review merge", ReviewMerge, true)), 835));
        pathActions.Children.Add(Columns(Hint("Direction applies to all checks. Switching direction clears them."), checkedCount));
        Border LineDetail(int side, string title)
        {
            fullLine[side].FontFamily = new FontFamily("Consolas");
            return RustyUi.Inset(new StackPanel { Spacing = 5, Children = { Hint(title), fullLine[side] } });
        }
        lineDetails.Content = RustyUi.Pair(LineDetail(0, "Original"), LineDetail(1, "Working copy"), 640);
        lines.SelectionChanged += (_, _) =>
        {
            lineDetails.Visibility = ShowIf(lines.SelectedIndex >= 0);
            if (lines.SelectedIndex >= 0) ShowLines(visibleLines[lines.SelectedIndex].GetProperty("cells"));
        };
        column.ValueChanged += (_, _) =>
        {
            columnNumber.Text = $"Column {column.Value:N0}";
            if (inspector.Visibility != Visibility.Visible) return;
            columnDelay.Stop();
            columnDelay.Start();
        };
        columnDelay.Tick += async (_, _) =>
        {
            if (forkBusy) return;
            columnDelay.Stop();
            if (inspector.Visibility == Visibility.Visible && hostIndex == 2)
                await GuardAsync(() => ForkTask("Moving columns together…", () => LoadLines(firstLine, true)));
        };
        blockTools.Child = RustyUi.Toolbar(ActionButton("Earlier change", () => Jump(-1)), ActionButton("Next change", () => Jump(1)));
        previousLines.Click += async (_, _) => await GuardAsync(() => PageLines(-80));
        nextLines.Click += async (_, _) => await GuardAsync(() => PageLines(80));
        columnControl.Child = Columns(column, columnNumber);
        lineTools.Child = RustyUi.Toolbar(previousLines, nextLines, ActionButton("Read full lines", ReadFullLines));
        inspector.Children.Add(Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Columns(lineRange, blockTools), columnControl,
                RustyUi.Cells((Heading("Original"), 1), (Heading("Working copy"), 1)),
                lines, lineTools, lineDetails
            }
        }));
        inspectionFacts.Visibility = Visibility.Collapsed;
        return ForkPage(Card(new StackPanel
        {
            Spacing = 8,
            Children = { Columns(Heading("Compared path"), Local("Back to changes", () => GoTo(1))), inspectionEmpty, pathActions }
        }), inspector, inspectionFacts);
    }

    private void ClearInspection()
    {
        inspected = -1;
        columnDelay.Stop();
        inspector.Visibility = pathActions.Visibility = inspectionFacts.Visibility = Visibility.Collapsed;
        inspectionEmpty.Visibility = Visibility.Visible;
        inspection.Text = "";
        inspectionFacts.Content = null;
        inspection.ContextFlyout = null;
        lines.Items.Clear();
        visibleLines = [];
        blocks = [];
        lineDetails.Visibility = Visibility.Collapsed;
        foreach (var line in fullLine) line.Text = "";
    }

    private Task Inspect() => ForkTask("Reading and verifying both versions…", InspectSelected);

    private Task Adjacent(bool previous)
    {
        if (hostIndex != 2 || inspected < 0) return Task.CompletedTask;
        return ForkTask("Moving to the next matching path…", async () =>
        {
            int position = (await CallAsync(new
            {
                op = "adjacent", revision, query = activeQuery, filter = activeFilter, index = inspected, previous
            })).GetInt32();
            int page = position / 100 * 100;
            if (page != offset) await LoadChanges(page, activeFilter, activeQuery);
            entries.SelectedIndex = position - page;
            entries.ScrollIntoView(entries.SelectedItem);
            await InspectSelected();
        });
    }

    private async Task InspectSelected()
    {
        if (entries.SelectedIndex < 0)
        {
            Notify("Select a path to inspect.");
            return;
        }
        var item = shown[entries.SelectedIndex];
        var data = await Job(new { op = "inspect", revision, index = item.GetProperty("index").GetInt32() });
        ClearInspection();
        inspected = item.GetProperty("index").GetInt32();
        inspectCheck.IsChecked = selected.Contains(inspected);
        inspectCheck.IsEnabled = item.GetProperty("selectable").GetBoolean();
        inspectionEmpty.Visibility = Visibility.Collapsed;
        pathActions.Visibility = inspectionFacts.Visibility = Visibility.Visible;
        inspection.Text = $"{item.GetProperty("name").GetString()}  ·  {item.GetProperty("status").GetString()}";
        inspectionFacts.Content = CurrentVersions(item);
        inspectionFacts.IsExpanded = !item.GetProperty("inspect").GetBoolean();
        var menu = new MenuFlyout();
        CopyPathOptions(menu, item);
        inspection.ContextFlyout = menu;
        if (item.GetProperty("status").GetString() == "Type conflict")
            inspection.Text += "\nA file and a folder share this path. Resolve the conflict outside Fork, then rescan.";
        if (!item.GetProperty("inspect").GetBoolean())
        {
            inspection.Text += "\nFolders are selected separately. Include their children individually.";
            GoTo(2);
            return;
        }
        lineCount = data.GetProperty("count").GetInt32();
        blocks = data.GetProperty("changes").EnumerateArray().Select(i => i.GetInt32()).ToArray();
        block = blocks.Length > 0 ? 0 : -1;
        inspection.Text += $"  ·  {data.GetProperty("label").GetString()}  ·  {blocks.Length:N0} changed blocks";
        column.Value = 1;
        column.Maximum = Math.Max(2, data.GetProperty("columns").GetInt32());
        columnControl.Visibility = ShowIf(column.Maximum > 20);
        blockTools.Visibility = ShowIf(blocks.Length > 0);
        lines.Visibility = lineTools.Visibility = ShowIf(lineCount > 0);
        await LoadLines(block < 0 ? 0 : Math.Max(0, blocks[0] - 2));
        inspector.Visibility = Visibility.Visible;
        GoTo(2);
    }

    private Task PageLines(int step)
    {
        int next = Math.Max(0, firstLine + step);
        if (next == firstLine || next >= lineCount) return Task.CompletedTask;
        block = Array.FindLastIndex(blocks, item => item <= next);
        return ForkTask("Reading lines…", () => LoadLines(next));
    }

    private Task Jump(int step)
    {
        if (blocks.Length == 0) { Notify("No differences in the displayed contents."); return Task.CompletedTask; }
        block = block < 0 ? 0 : (block + step + blocks.Length) % blocks.Length;
        return ForkTask("Reading a change…", () => LoadLines(Math.Max(0, blocks[block] - 2)));
    }

    private static string LineText(JsonElement cell) => cell.ValueKind == JsonValueKind.Null
        ? "—" : $"{cell.GetProperty("number").GetInt32(),5}  {cell.GetProperty("text").GetString()}";

    private static Border CodeCell(JsonElement cell, bool changed, bool original)
    {
        bool highlight = changed && cell.ValueKind != JsonValueKind.Null;
        var marker = highlight ? original ? "−" : "+" : " ";
        var gutter = RustyUi.Cell(cell.ValueKind == JsonValueKind.Null ? "—" : $"{marker} {cell.GetProperty("number").GetInt32()}",
            numeric: true, muted: true);
        gutter.Width = 54;
        var label = new TextBlock { FontFamily = new FontFamily("Consolas"), TextTrimming = TextTrimming.CharacterEllipsis };
        if (highlight && cell.GetProperty("length").GetInt32() > 0)
        {
            string text = cell.GetProperty("text").GetString() ?? "";
            int start = cell.GetProperty("start").GetInt32(), end = start + cell.GetProperty("length").GetInt32();
            label.Inlines.Add(new Run { Text = text[..start] });
            label.Inlines.Add(new Underline
            {
                Inlines = { new Run { Text = text[start..end], FontWeight = Microsoft.UI.Text.FontWeights.Bold } }
            });
            label.Inlines.Add(new Run { Text = text[end..] });
        }
        else label.Text = cell.ValueKind == JsonValueKind.Null ? "" : cell.GetProperty("text").GetString() ?? "";
        return new Border
        {
            Padding = new Thickness(4),
            Background = highlight ? new SolidColorBrush(original ? Microsoft.UI.Colors.OrangeRed : Microsoft.UI.Colors.SeaGreen) { Opacity = 0.16 } : null,
            Child = Row(gutter, label, new Grid())
        };
    }

    private void ShowLines(JsonElement cells)
    {
        for (int i = 0; i < fullLine.Length; i++) fullLine[i].Text = LineText(cells[i]);
        lineDetails.ChangeView(null, 0, null);
    }

    private Task ReadFullLines() => ForkTask("Reading the selected lines…", async () =>
    {
        if (lines.SelectedIndex < 0) { Notify("Select an aligned row first."); return; }
        var data = await CallAsync(new { op = "fullLine", index = firstLine + lines.SelectedIndex });
        ShowLines(data.GetProperty("cells"));
        lineDetails.StartBringIntoView();
    });

    private async Task CopyLine(int index, int side)
    {
        var row = await CallAsync(new { op = "fullLine", index });
        await CopyForkText(row.GetProperty("cells")[side].GetProperty("text").GetString() ?? "");
    }

    private async Task LoadLines(int offset, bool keep = false)
    {
        var data = await CallAsync(new { op = "lines", offset, column = (int)column.Value - 1 });
        int selection = keep ? lines.SelectedIndex : -1;
        lines.Items.Clear();
        firstLine = offset;
        visibleLines = data.EnumerateArray().ToArray();
        foreach (var line in visibleLines)
        {
            var pair = line.GetProperty("cells");
            var changed = line.GetProperty("changed").GetBoolean();
            var item = new ListViewItem
            {
                Content = RustyUi.Cells((CodeCell(pair[0], changed, true), 1), (CodeCell(pair[1], changed, false), 1)),
                Style = StyleFor("ResultItem"), Padding = new(0), Margin = new(0), MinHeight = 26
            };
            int index = offset + lines.Items.Count;
            var menu = new MenuFlyout();
            if (pair[0].ValueKind != JsonValueKind.Null) menu.Items.Add(ForkMenu("Copy original line", () => CopyLine(index, 0)));
            if (pair[1].ValueKind != JsonValueKind.Null) menu.Items.Add(ForkMenu("Copy working line", () => CopyLine(index, 1)));
            item.ContextFlyout = menu;
            item.DoubleTapped += async (_, _) =>
            {
                lines.SelectedItem = item;
                await GuardAsync(ReadFullLines);
            };
            AutomationProperties.SetName(item, $"{(changed ? "Changed" : "Same")}. Original {LineText(pair[0])}. Copy {LineText(pair[1])}");
            lines.Items.Add(item);
        }
        lineRange.Text = lineCount == 0 ? "Both previews are empty." :
            $"{offset + 1:N0}–{offset + visibleLines.Length:N0} of {lineCount:N0} aligned rows";
        previousLines.IsEnabled = offset > 0;
        nextLines.IsEnabled = offset + visibleLines.Length < lineCount;
        previousLines.Visibility = nextLines.Visibility = ShowIf(offset > 0 || offset + visibleLines.Length < lineCount);
        if (block >= 0 && blocks[block] >= offset && blocks[block] < offset + visibleLines.Length)
        {
            if (selection < 0) selection = blocks[block] - offset;
            lineRange.Text += $"  ·  Change {block + 1:N0} of {blocks.Length:N0}";
        }
        if (selection >= 0 && selection < visibleLines.Length) lines.SelectedIndex = selection;
        if (visibleLines.Length > 0) lines.ScrollIntoView(lines.Items[Math.Max(0, lines.SelectedIndex - 2)]);
    }

    private readonly TextBlock reviewHint = PathText("");
    private readonly StackPanel reviewEmpty = new() { Spacing = 10 };
    private readonly StackPanel reviewPanel = new() { Visibility = Visibility.Collapsed, Spacing = 12 };
    private readonly ListView actions = new() { MaxHeight = 340 };
    private readonly Border actionHeader = new();
    private readonly Border actionVersions = new();
    private readonly Button previousActions = new() { Content = "Previous" };
    private readonly Button nextActions = new() { Content = "Next" };
    private readonly TextBlock actionDetails = PathText("");
    private readonly TextBlock actionRange = PathText("");
    private readonly TextBox phrase = new() { MaxLength = 8, IsSpellCheckEnabled = false, IsTextPredictionEnabled = false };
    private readonly CheckBox reviewed = new() { Content = "I reviewed the destination and all actions." };
    private JsonElement[] edits = [];
    private string required = "";
    private ulong token;
    private int actionOffset, actionCount;

    private Grid ReviewPage()
    {
        reviewEmpty.Children.Add(RustyUi.Empty("\uE73A", "Nothing to confirm",
            "Preview a new working copy or review a merge or discard from Changes. No files are written during review."));
        reviewEmpty.Children.Add(RustyUi.Toolbar(Local("Projects", () => GoTo(0)), Local("Changes", () => GoTo(1))));
        AutomationProperties.SetName(actions, "Reviewed operations in execution order");
        actions.SelectionChanged += (_, _) =>
        {
            if (actions.SelectedIndex < 0) return;
            var edit = edits[actions.SelectedIndex];
            actionDetails.Text = $"{edit.GetProperty("action").GetString()}: {edit.GetProperty("path").GetString()}  ·  {ActionStatus(edit)}\n"
                + $"Sender: {edit.GetProperty("from").GetString()}\nDestination: {edit.GetProperty("to").GetString()}";
            actionVersions.Child = Versions(edit.GetProperty("before").GetString() ?? "", edit.GetProperty("after").GetString() ?? "",
                edit.GetProperty("base").GetString() ?? "", "Before", "After");
        };
        previousActions.Click += async (_, _) => await GuardAsync(() => PageActions(-100));
        nextActions.Click += async (_, _) => await GuardAsync(() => PageActions(100));
        actionHeader.Style = StyleFor("Inset");
        actionHeader.Padding = new(10, 6, 10, 6);
        var details = Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Columns(actionRange, RustyUi.Toolbar(previousActions, nextActions)), actionHeader, actions, actionDetails, actionVersions
            }
        });
        var verify = Card(new StackPanel
        {
            Spacing = 10,
            Children =
            {
                Columns(Heading("Verify destination"), Local("Back", () => GoTo(required == "CREATE" || revision == 0 ? 0 : 1))),
                reviewHint, reviewed, phrase,
                RustyUi.Toolbar(ActionButton("Confirm…", CommitReview, true), ActionButton("Cancel review", CancelReview))
            }
        });
        details.VerticalAlignment = verify.VerticalAlignment = VerticalAlignment.Top;
        reviewPanel.Children.Add(RustyUi.Pair(details, verify, 810, 1.55));
        return ForkPage(reviewEmpty, reviewPanel);
    }

    private static string ActionStatus(JsonElement edit)
    {
        var status = edit.GetProperty("status").GetString() ?? "";
        if (edit.GetProperty("automatic").GetBoolean()) status += "  ·  Required parent";
        if (edit.GetProperty("risk").GetBoolean()) status += "  ·  Overrides destination edits";
        return status;
    }

    private Grid ActionColumns(string action, string path, string status, bool header = false)
    {
        var value = required == "CREATE" ? RustyUi.Cell(status, numeric: true, muted: header) : Hint(status);
        return RustyUi.Cells((Hint(action), 1.15), (RustyUi.Cell(path, muted: header), 2.15), (value, 1.65));
    }

    private Task CancelReview() => ForkTask("Cancelling review…", async () =>
    {
        bool create = required == "CREATE";
        await CallAsync(new { op = "cancel" });
        ClearReview();
        GoTo(create ? 0 : 1);
    });

    private async Task<bool> CanReplaceReview() => token == 0 || await ConfirmAsync("Replace this review?",
        "A new review will replace the current one. This does not apply any file changes.", "Continue");

    private void ClearReview()
    {
        reviewPanel.Visibility = Visibility.Collapsed;
        reviewEmpty.Visibility = Visibility.Visible;
        reviewHint.Text = "";
        token = 0;
        required = phrase.Text = "";
        reviewed.IsChecked = false;
        actions.Items.Clear();
        edits = [];
        actionDetails.Text = "";
        actionVersions.Child = null;
    }

    private void ShowReview(JsonElement plan, string summary)
    {
        ClearReview();
        required = plan.GetProperty("phrase").GetString() ?? "";
        token = plan.GetProperty("token").GetUInt64();
        actionCount = plan.TryGetProperty("count", out var count) ? count.GetInt32() : 0;
        phrase.Header = $"Type {required} exactly to continue";
        reviewHint.Text = summary;
        var acknowledgement = required == "DISCARD" ? "I reviewed the retained location and contents." : "I reviewed the destination and all actions.";
        reviewed.Content = new TextBlock { Text = acknowledgement, TextWrapping = TextWrapping.Wrap };
        AutomationProperties.SetName(reviewed, acknowledgement);
        reviewed.IsEnabled = false;
        reviewEmpty.Visibility = Visibility.Collapsed;
        reviewPanel.Visibility = Visibility.Visible;
        GoTo(3);
        forkPages[3].Body.ChangeView(null, 0, null);
    }

    private Task ReviewMerge() => ForkTask("Resolving required parents and removals…", async () =>
    {
        if (revision == 0) { Notify("Rescan the project before reviewing a merge."); return; }
        if (selected.Count == 0) { Notify("Check at least one change before reviewing."); return; }
        if (!await CanReplaceReview()) return;
        var plan = await CallAsync(new { op = "review", revision, reverse = direction.SelectedIndex == 1, selected = selected.ToArray() });
        ShowReview(plan, $"{plan.GetProperty("direction").GetString()}\nDestination: {plan.GetProperty("target").GetString()}\n"
            + $"{plan.GetProperty("count").GetInt32():N0} actions  ·  {plan.GetProperty("parents").GetInt32():N0} required parents  ·  "
            + $"{plan.GetProperty("removals").GetInt32():N0} removals  ·  {plan.GetProperty("overrides").GetInt32():N0} overrides\n\n"
            + "The sending side wins for each whole file. Previous versions are backed up beside the destination. "
            + "An interrupted merge may leave some changes applied. Rescan before retrying.");
        await LoadActions(token, 0);
    });

    private Task ReviewDiscard() => ForkTask("Checking the recovery location…", async () =>
    {
        if (!await CanReplaceReview()) return;
        var plan = await CallAsync(new { op = "reviewDiscard", revision });
        ShowReview(plan, $"Retire this project and rename the entire working copy.\n\nOriginal: {plan.GetProperty("source").GetString()}\n"
            + $"Working copy: {plan.GetProperty("copy").GetString()}\nRetain as: {plan.GetProperty("target").GetString()}\n\n"
            + $"{plan.GetProperty("changes").GetInt32():N0} differing paths  ·  {plan.GetProperty("conflicts").GetInt32():N0} conflicts\n"
            + "The listed entries stay together in one renamed folder. Nothing will be merged or deleted. The original and backups stay untouched. This does not free disk space.");
        await LoadActions(token, 0);
    });

    private Task PageActions(int step)
    {
        int next = actionOffset + step;
        return next < 0 || next >= actionCount ? Task.CompletedTask :
            ForkTask("Reading reviewed actions…", () => LoadActions(token, next));
    }

    private async Task LoadActions(ulong planToken, int offset)
    {
        var data = await CallAsync(new { op = "actions", token = planToken, offset });
        actions.Items.Clear();
        actionOffset = offset;
        edits = data.EnumerateArray().ToArray();
        string labelPrefix = required == "DISCARD" ? "Retained paths" : "Actions";
        actionRange.Text = actionCount > 0 ? $"{labelPrefix} {offset + 1:N0}–{offset + edits.Length:N0} of {actionCount:N0}"
            : required == "DISCARD" ? "The working copy is empty. Only the folder will be retained."
            : "Empty original. Only the working folder will be created.";
        previousActions.Visibility = nextActions.Visibility = ShowIf(actionCount > 100);
        previousActions.IsEnabled = offset > 0;
        nextActions.IsEnabled = offset + edits.Length < actionCount;
        actionHeader.Visibility = actions.Visibility = actionDetails.Visibility = actionVersions.Visibility = ShowIf(actionCount != 0);
        actionHeader.Child = ActionColumns("Action", "Relative path", required == "CREATE" ? "Size" : "Status", true);
        foreach (var edit in edits)
        {
            var status = ActionStatus(edit);
            var action = edit.GetProperty("action").GetString() ?? "";
            var path = edit.GetProperty("path").GetString() ?? "";
            var label = $"{action}   {path}";
            var item = new ListViewItem
            {
                Style = StyleFor("ResultItem"), Padding = new(10, 5, 10, 5),
                Content = ActionColumns(action, path, status)
            };
            var menu = new MenuFlyout();
            menu.Items.Add(ForkMenu("Copy sender path", () => CopyForkText(edit.GetProperty("from").GetString() ?? "")));
            menu.Items.Add(ForkMenu("Copy destination path", () => CopyForkText(edit.GetProperty("to").GetString() ?? "")));
            item.ContextFlyout = menu;
            ToolTipService.SetToolTip(item, $"{label}\n{status}\nBefore: {edit.GetProperty("before").GetString()}\nAfter: {edit.GetProperty("after").GetString()}");
            AutomationProperties.SetName(item, $"{label}, {status}");
            actions.Items.Add(item);
        }
        if (edits.Length > 0) actions.SelectedIndex = 0;
        reviewed.IsEnabled = true;
    }

    private Task CommitReview() => ForkTask("Confirming reviewed actions…", async () =>
    {
        if (token == 0 || reviewed.IsChecked != true || phrase.Text != required)
        {
            Notify($"Review the actions, check the box and type {required} exactly.");
            return;
        }
        bool discard = required == "DISCARD", create = required == "CREATE";
        if (!await ConfirmAsync(discard ? "Retire this project?" : create ? "Create this working copy?" : "Apply these actions?", reviewHint.Text,
            discard ? "Retire and retain" : create ? "Create full copy" : "Apply merge")) return;
        var command = new { op = "commit", token, phrase = phrase.Text };
        ClearScan();
        JsonElement result;
        try { result = await Job(command, true); }
        catch (PreviewException error)
        {
            openedBackup = "";
            receipt.Text = "";
            receipt.Visibility = backupPanel.Visibility = Visibility.Collapsed;
            backupLocation.Text = "For an interrupted merge, choose the backup path shown in the error. The project’s last completed backup may be older.";
            failure.Text = $"The operation stopped. Check these details before retrying.\n{error.Message}";
            failurePanel.Visibility = Visibility.Visible;
            GoTo(4);
            throw;
        }
        failurePanel.Visibility = Visibility.Collapsed;
        if (discard)
        {
            projectId = "";
            lastBackup = "";
            retained = result.GetProperty("recovery").GetString() ?? "";
            recovery.Text = $"Discarded copy retained at {retained}";
            retainedPanel.Visibility = Visibility.Visible;
            await ReadProjects();
            GoTo(0);
            Notify("Project retired. The original and backups are unchanged.", InfoBarSeverity.Success);
        }
        else
        {
            if (create) source.Text = parent.Text = name.Text = "";
            await ShowSession(result);
            Notify(create ? "Working copy created and verified." : "Merge complete. Review the last backup from Recovery.", InfoBarSeverity.Success);
        }
    });
}
