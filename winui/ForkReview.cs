using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly TextBlock inspection = PathText("Select a path on Changes to inspect both sides.");
    private readonly StackPanel inspector = new() { Visibility = Visibility.Collapsed, Spacing = 8 };
    private readonly ListView lines = new() { Height = 320 };
    private readonly TextBlock lineRange = PathText("");
    private readonly TextBlock fullLine = PathText("");
    private readonly Slider column = new() { Header = "First visible column", Minimum = 1, Maximum = 2, Value = 1, StepFrequency = 1 };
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
        pathActions.Children.Add(Commands(ActionButton("Previous path", () => Adjacent(true)),
            ActionButton("Next path", () => Adjacent(false)), inspectCheck));
        pathActions.Children.Add(Commands(inspectDirection, Local("Clear checks", ClearSelection), ActionButton("Review merge", ReviewMerge, true)));
        pathActions.Children.Add(Caption("Direction applies to all checks. Switching direction clears them."));
        fullLine.FontFamily = new FontFamily("Consolas");
        lines.SelectionChanged += (_, _) =>
        {
            if (lines.SelectedIndex < 0) { fullLine.Text = ""; return; }
            var pair = visibleLines[lines.SelectedIndex].GetProperty("cells");
            fullLine.Text = $"Original: {LineText(pair[0])}\nWorking copy: {LineText(pair[1])}";
        };
        column.ValueChanged += (_, _) =>
        {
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
        inspector.Children.Add(Columns(lineRange, Commands(
            ActionButton("Earlier change", () => Jump(-1)), ActionButton("Next change", () => Jump(1)))));
        inspector.Children.Add(column);
        inspector.Children.Add(Columns(Label("Original"), Label("Working copy"), true));
        inspector.Children.Add(lines);
        inspector.Children.Add(Commands(ActionButton("Previous lines", () => PageLines(-80)), ActionButton("Next lines", () => PageLines(80)),
            ActionButton("Read full lines", ReadFullLines)));
        inspector.Children.Add(new ScrollViewer { MaxHeight = 160, Content = fullLine });
        return ForkPage(Card(new StackPanel
        {
            Spacing = 8,
            Children = { Columns(Heading("Compared path"), Local("Back to changes", () => GoTo(1))), inspection, pathActions, inspector }
        }));
    }

    private void ClearInspection()
    {
        inspected = -1;
        columnDelay.Stop();
        inspector.Visibility = pathActions.Visibility = Visibility.Collapsed;
        inspection.Text = "Select a path on Changes to inspect both sides.";
        inspection.ContextFlyout = null;
        lines.Items.Clear();
        visibleLines = [];
        blocks = [];
        fullLine.Text = "";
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
        pathActions.Visibility = Visibility.Visible;
        inspection.Text = ItemDescription(item);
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
        inspection.Text += $"\n\n{data.GetProperty("label").GetString()}  ·  {blocks.Length:N0} changed blocks";
        column.Value = 1;
        column.Maximum = Math.Max(2, data.GetProperty("columns").GetInt32());
        column.Visibility = ShowIf(column.Maximum > 20);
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
        var label = new TextBlock { FontFamily = new FontFamily("Consolas"), TextTrimming = TextTrimming.CharacterEllipsis };
        if (highlight && cell.GetProperty("length").GetInt32() > 0)
        {
            string text = cell.GetProperty("text").GetString() ?? "";
            int start = cell.GetProperty("start").GetInt32(), end = start + cell.GetProperty("length").GetInt32();
            label.Inlines.Add(new Run { Text = $"{marker}{cell.GetProperty("number").GetInt32(),5}  {text[..start]}" });
            label.Inlines.Add(new Underline
            {
                Inlines = { new Run { Text = text[start..end], FontWeight = Microsoft.UI.Text.FontWeights.Bold } }
            });
            label.Inlines.Add(new Run { Text = text[end..] });
        }
        else label.Text = marker + LineText(cell);
        return new Border
        {
            Padding = new Thickness(4),
            Background = highlight ? new SolidColorBrush(original ? Microsoft.UI.Colors.OrangeRed : Microsoft.UI.Colors.SeaGreen) { Opacity = 0.16 } : null,
            Child = label
        };
    }

    private Task ReadFullLines() => ForkTask("Reading the selected lines…", async () =>
    {
        if (lines.SelectedIndex < 0) { Notify("Select an aligned row first."); return; }
        var data = await CallAsync(new { op = "fullLine", index = firstLine + lines.SelectedIndex });
        var pair = data.GetProperty("cells");
        fullLine.Text = $"Original: {LineText(pair[0])}\nWorking copy: {LineText(pair[1])}";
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
                Content = Columns(CodeCell(pair[0], changed, true), CodeCell(pair[1], changed, false), true),
                Padding = new Thickness(0), HorizontalContentAlignment = HorizontalAlignment.Stretch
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
        if (block >= 0 && blocks[block] >= offset && blocks[block] < offset + visibleLines.Length)
        {
            if (selection < 0) selection = blocks[block] - offset;
            lineRange.Text += $"  ·  Change {block + 1:N0} of {blocks.Length:N0}";
        }
        if (selection >= 0 && selection < visibleLines.Length) lines.SelectedIndex = selection;
        if (visibleLines.Length > 0) lines.ScrollIntoView(lines.Items[Math.Max(0, lines.SelectedIndex - 2)]);
    }

    private readonly TextBlock reviewHint = PathText("Preview a new working copy, or review a merge or discard from Changes.");
    private readonly StackPanel reviewPanel = new() { Visibility = Visibility.Collapsed, Spacing = 12 };
    private readonly ListView actions = new() { Height = 220 };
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
        AutomationProperties.SetName(actions, "Reviewed operations in execution order");
        actions.SelectionChanged += (_, _) =>
        {
            if (actions.SelectedIndex < 0) return;
            var edit = edits[actions.SelectedIndex];
            actionDetails.Text = $"{edit.GetProperty("action").GetString()}: {edit.GetProperty("path").GetString()}\n"
                + $"Sender: {edit.GetProperty("from").GetString()}\nDestination: {edit.GetProperty("to").GetString()}\n"
                + $"Before: {edit.GetProperty("before").GetString()}\nAfter: {edit.GetProperty("after").GetString()}\n"
                + $"Base: {edit.GetProperty("base").GetString()}";
        };
        reviewPanel.Children.Add(Columns(actionRange, Commands(
            ActionButton("Previous", () => PageActions(-100)), ActionButton("Next", () => PageActions(100)))));
        reviewPanel.Children.Add(actions);
        reviewPanel.Children.Add(actionDetails);
        reviewPanel.Children.Add(reviewed);
        reviewPanel.Children.Add(Columns(phrase, ActionButton("Confirm…", CommitReview, true)));
        reviewPanel.Children.Add(ActionButton("Cancel review", CancelReview));
        return ForkPage(Card(new StackPanel
        {
            Spacing = 10, Children = { Columns(Heading("Verify the destination"), Local("Back", () => GoTo(required == "CREATE" || revision == 0 ? 0 : 1))), reviewHint, reviewPanel }
        }));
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
        reviewHint.Text = "Preview a new working copy, or review a merge or discard from Changes.";
        token = 0;
        required = phrase.Text = "";
        reviewed.IsChecked = false;
        actions.Items.Clear();
        edits = [];
        actionDetails.Text = "";
    }

    private void ShowReview(JsonElement plan, string summary)
    {
        ClearReview();
        required = plan.GetProperty("phrase").GetString() ?? "";
        token = plan.GetProperty("token").GetUInt64();
        actionCount = plan.TryGetProperty("count", out var count) ? count.GetInt32() : 0;
        phrase.Header = $"Type {required} exactly to continue";
        reviewHint.Text = summary;
        reviewed.Content = required == "DISCARD" ? "I reviewed the retained location and contents." : "I reviewed the destination and all actions.";
        reviewed.IsEnabled = false;
        reviewPanel.Visibility = Visibility.Visible;
        GoTo(3);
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
            + "The entries below stay together in one renamed folder. Nothing will be merged or deleted. The original and backups stay untouched. This does not free disk space.");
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
        actions.Visibility = ShowIf(actionCount != 0);
        foreach (var edit in edits)
        {
            var status = edit.GetProperty("status").GetString() ?? "";
            if (edit.GetProperty("automatic").GetBoolean()) status += "  ·  Required parent";
            if (edit.GetProperty("risk").GetBoolean()) status += "  ·  Overrides destination edits";
            var label = $"{edit.GetProperty("action").GetString()}   {edit.GetProperty("path").GetString()}";
            var item = new ListViewItem
            {
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = new StackPanel { Children = { Label(label), Caption(status) } }
            };
            var menu = new MenuFlyout();
            menu.Items.Add(ForkMenu("Copy sender path", () => CopyForkText(edit.GetProperty("from").GetString() ?? "")));
            menu.Items.Add(ForkMenu("Copy destination path", () => CopyForkText(edit.GetProperty("to").GetString() ?? "")));
            item.ContextFlyout = menu;
            ToolTipService.SetToolTip(item, $"{label}\nBefore: {edit.GetProperty("before").GetString()}\nAfter: {edit.GetProperty("after").GetString()}");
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
