using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly StackPanel retainedPanel = new() { Visibility = Visibility.Collapsed, Spacing = 8 };
    private readonly TextBlock recovery = PathText("");
    private readonly TextBlock failure = PathText("");
    private readonly StackPanel failurePanel = new() { Visibility = Visibility.Collapsed, Spacing = 6 };
    private readonly TextBlock backupLocation = PathText("Select a saved project’s last backup or choose a backup folder.");
    private readonly TextBox receipt = new()
    {
        AcceptsReturn = true, IsReadOnly = true, IsSpellCheckEnabled = false,
        TextWrapping = TextWrapping.Wrap, Height = 270, Visibility = Visibility.Collapsed
    };
    private readonly StackPanel backupPanel = new() { Visibility = Visibility.Collapsed, Spacing = 8 };
    private string lastBackup = "", openedBackup = "", retained = "";

    private async Task PickOriginal()
    {
        if (await OpenFolderAsync() is string path) await ReviewForkInputs([path]);
    }

    private Task ReviewForkInputs(string[] paths) => StageForkInputs(paths, true);

    private Task StageForkInputs(string[] paths, bool useParent)
    {
        if (forkBusy) throw new InvalidOperationException("Finish the active task before choosing a folder.");
        return ForkTask("Checking the chosen folders…", async () =>
        {
            var result = await CallAsync(new { op = "inputs", paths, parent = useParent });
            string original = result.GetProperty("source").GetString() ?? "";
            string directory = result.GetProperty("parent").GetString() ?? "";
            string workingName = result.GetProperty("name").GetString() ?? "";
            bool draft = source.Text.Length + parent.Text.Length + name.Text.Length > 0;
            if (draft && (source.Text != original || parent.Text != directory || name.Text != workingName)
                && !await ConfirmAsync("Replace the working-copy draft?",
                    $"Original: {original}\nNew copy: {Path.Combine(directory, workingName)}\n\nThis replaces the folder choices and any copy review. No files will change.", "Use folders")) return;
            source.Text = original;
            parent.Text = directory;
            name.Text = workingName;
            GoTo(0);
            Notify("Folders ready. Preview the full copy to check each path before writing.");
        });
    }

    private async Task ClearDraft()
    {
        if (source.Text.Length + parent.Text.Length + name.Text.Length == 0) return;
        if (!await ConfirmAsync("Clear folder choices?", "Only the working-copy draft and its review will be cleared.", "Clear")) return;
        if (required == "CREATE") await CallAsync(new { op = "cancel" });
        source.Text = parent.Text = name.Text = "";
    }

    private async Task CancelJob()
    {
        if (!canCancel) return;
        await CallAsync(new { op = "cancel" });
        Notify("Cancelling the current read…");
    }

    private void RegisterForkCommands()
    {
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            args.Handled = true;
            args.AcceptedOperation = !forkBusy && !hostDialog && args.DataView.Contains(StandardDataFormats.StorageItems)
                ? DataPackageOperation.Copy : DataPackageOperation.None;
            args.DragUIOverride.Caption = "Use an original folder and optional destination parent";
        };
        Root.Drop += async (_, args) =>
        {
            args.Handled = true;
            if (forkBusy || hostDialog || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var deferral = args.GetDeferral();
            try
            {
                await GuardAsync(async () =>
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    await ReviewForkInputs(items.Select(item => item.Path).ToArray());
                });
            }
            finally { deferral.Complete(); }
        };
        void Shortcut(VirtualKey key, Func<Task> work, VirtualKeyModifiers modifiers = VirtualKeyModifiers.Control) =>
            AddAccelerator(key, modifiers, async () => { if (!forkBusy) await GuardAsync(work); });
        Shortcut(VirtualKey.O, PickOriginal);
        Shortcut(VirtualKey.F5, () => hostIndex switch
        {
            0 => LoadProjects(),
            4 when openedBackup.Length > 0 => ReadBackup(openedBackup),
            _ => Rescan()
        }, VirtualKeyModifiers.None);
        Shortcut(VirtualKey.Enter, () => hostIndex switch
        {
            0 => PreviewCopy(),
            1 or 2 => ReviewMerge(),
            _ => Task.CompletedTask
        });
        Shortcut(VirtualKey.F7, () => hostIndex == 2 ? Jump(1) : Task.CompletedTask, VirtualKeyModifiers.None);
        Shortcut(VirtualKey.F7, () => hostIndex == 2 ? Jump(-1) : Task.CompletedTask, VirtualKeyModifiers.Shift);
        Shortcut(VirtualKey.Left, () => Adjacent(true), VirtualKeyModifiers.Menu);
        Shortcut(VirtualKey.Right, () => Adjacent(false), VirtualKeyModifiers.Menu);
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (forkBusy || revision == 0) return;
            GoTo(1);
            query.Focus(FocusState.Programmatic);
            query.SelectAll();
        });
        AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, async () =>
        {
            if (forkBusy) await GuardAsync(CancelJob);
            else if (hostIndex == 2) GoTo(1);
            else if (hostIndex == 3 && token != 0) await GuardAsync(CancelReview);
            else if (hostIndex != 0) GoTo(0);
        });
    }

    private Task CopyForkText(string text)
    {
        var data = new DataPackage();
        data.SetText(text);
        bool copied = Clipboard.SetContentWithOptions(data, new ClipboardContentOptions { IsAllowedInHistory = false, IsRoamable = false });
        Notify(copied ? "Copied." : "Clipboard unavailable.");
        return Task.CompletedTask;
    }

    private MenuFlyoutItem ForkMenu(string title, Func<Task> work)
    {
        var item = new MenuFlyoutItem { Text = title };
        item.Click += async (_, _) => { if (!forkBusy) await GuardAsync(work); };
        return item;
    }

    private void ChangeMenu(ListViewItem row, JsonElement item)
    {
        Task Select()
        {
            entries.SelectedItem = row;
            return Inspect();
        }
        var menu = new MenuFlyout();
        menu.Items.Add(ForkMenu("Inspect both sides", Select));
        CopyPathOptions(menu, item);
        row.ContextFlyout = menu;
    }

    private void CopyPathOptions(MenuFlyout menu, JsonElement item)
    {
        for (int side = 0; side < 2; side++)
        {
            string label = side == 0 ? "original" : "working";
            string path = item.GetProperty("paths")[side].GetString() ?? "";
            menu.Items.Add(ForkMenu($"Copy {label} path", () => CopyForkText(path)));
            if (item.GetProperty("hashes")[side].GetString() is string hash)
                menu.Items.Add(ForkMenu($"Copy {label} BLAKE3", () => CopyForkText(hash)));
        }
        if (item.GetProperty("hashes")[2].GetString() is string baseline)
            menu.Items.Add(ForkMenu("Copy base BLAKE3", () => CopyForkText(baseline)));
    }

    private static Grid ProjectColumns(string original, string working, bool header = false) =>
        RustyUi.Cells((RustyUi.Cell(original, muted: header), 1), (RustyUi.Cell(working, muted: header), 1));

    private ListViewItem SavedProjectRow(JsonElement project)
    {
        string original = project.GetProperty("source").GetString() ?? "";
        string working = project.GetProperty("copy").GetString() ?? "";
        string id = project.GetProperty("project").GetString() ?? "";
        string title = $"{Path.GetFileName(original)}  →  {Path.GetFileName(working)}";
        var row = new ListViewItem
        {
            Style = StyleFor("ResultItem"), Padding = new(10, 6, 10, 6),
            Content = ProjectColumns(Path.GetFileName(original), Path.GetFileName(working))
        };
        ToolTipService.SetToolTip(row, ProjectLabel(project));
        AutomationProperties.SetName(row, $"{title}. Original: {original}. Working copy: {working}");
        row.DoubleTapped += async (_, _) => await GuardAsync(() => ScanProject(id));
        var menu = new MenuFlyout();
        menu.Items.Add(ForkMenu("Compare now", () => ScanProject(id)));
        menu.Items.Add(ForkMenu("Open original", () => OpenSaved(0, id)));
        menu.Items.Add(ForkMenu("Open working copy", () => OpenSaved(1, id)));
        if (project.GetProperty("backup").GetString() is string path)
            menu.Items.Add(ForkMenu("Review last backup", () => ReadBackup(path)));
        menu.Items.Add(ForkMenu("Copy original path", () => CopyForkText(original)));
        menu.Items.Add(ForkMenu("Copy working path", () => CopyForkText(working)));
        row.ContextFlyout = menu;
        return row;
    }

    private Task OpenSaved(int side, string? id = null) => ForkTask("Checking the saved folder…", async () =>
    {
        if (id == null && projects.SelectedIndex < 0) { Notify("Select a saved project."); return; }
        var project = id ?? library[projects.SelectedIndex].GetProperty("project").GetString();
        await ShowFolder(await CallAsync(new { op = "savedFolder", project, side }));
    });

    private async Task ShowFolder(JsonElement path)
    {
        var folder = await Windows.Storage.StorageFolder.GetFolderFromPathAsync(path.GetString() ?? "");
        if (!await Launcher.LaunchFolderAsync(folder)) Notify("Windows could not open this folder.");
    }

    private Grid RecoveryPage()
    {
        retainedPanel.Children.Add(RustyUi.Inset(recovery));
        retainedPanel.Children.Add(RustyUi.Toolbar(ActionButton("Open retained copy", () => ForkTask("Checking retained folder…", async () =>
            await ShowFolder(await CallAsync(new { op = "retained" })))),
            ActionButton("Copy path", () => CopyForkText(retained)),
            Local("Dismiss", () => retainedPanel.Visibility = Visibility.Collapsed)));
        failurePanel.Children.Add(RustyUi.Inset(failure));
        failurePanel.Children.Add(ActionButton("Copy failure details", () => CopyForkText(failure.Text)));
        backupPanel.Children.Add(RustyUi.Toolbar(ActionButton("Open backup", () => Section("")),
            ActionButton("Previous files", () => Section("previous")), ActionButton("Removed folders", () => Section("folders")),
            ActionButton("Staged files", () => Section("staged")), ActionButton("Copy location", () => CopyForkText(openedBackup))));
        backupPanel.Children.Add(Heading("Reviewed actions"));
        backupPanel.Children.Add(Hint("Review.txt lists planned actions, not completed steps."));
        receipt.FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Consolas");
        AutomationProperties.SetName(receipt, "Reviewed actions from the backup receipt");
        backupPanel.Children.Add(receipt);
        var picker = Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Heading("Merge backups"),
                RustyUi.Toolbar(ActionButton("Choose backup folder", ChooseBackup, true), ActionButton("Project’s last backup", () => ReadBackup(lastBackup))),
                backupLocation
            }
        });
        var guidance = RustyUi.Inset(new StackPanel
        {
            Spacing = 6,
            Children =
            {
                Heading("Before retrying"),
                PathText("Rescan the project after an interruption. Check previous versions and preserve newer edits before restoring files manually.")
            }
        });
        return ForkPage(failurePanel, RustyUi.Pair(picker, guidance, 740, 1.3), backupPanel);
    }

    private Grid ForkGuide()
    {
        static Border Section(string name, string text) =>
            Card(new StackPanel { Spacing = 6, Children = { Heading(name), PathText(text) } });
        var topics = RustyUi.Tiles(new[]
        {
            Section("From File Explorer", "Drop a local folder anywhere or use Ctrl+O. You can also launch Fork with the original folder as an argument. An optional second existing folder sets the copy’s parent. Choose a new name in Projects. Fork does not register a context menu."),
            Section("Create an independent copy", "Preview reads the original and checks the destination without starting a copy. Review the complete file list and available space. Type CREATE to build and verify a new copy, including hidden items and empty folders. Open the working copy and use your usual editors."),
            Section("Compare to the saved base", "F5 rescans both folders. Copy changed and Original changed mean only that side differs from the base. A conflict means both changed differently. Inspect paths for the two versions and base digest. File/folder conflicts and case-only renames need manual resolution."),
            Section("Choose a direction", "Copy → Original brings work back. Original → Copy updates the copy. Switching direction clears checks. Select incoming checks all matching sender changes across pages, including removals. It skips conflicts and destination-only edits. Check individual children to include them."),
            Section("Review the destination", "The sender wins for each whole file. Check the required parent folders, removals and any overridden edits. Type MERGE or OVERRIDE as shown, then confirm. Changes may stop partway through. An interrupted operation does not roll back completed steps."),
            Section("Recover previous files", "A backup is created beside the destination. Recovery reads Review.txt, which lists planned actions, not completed steps. Check previous for old files, folders for removed empty directories and staged for pending versions. Preserve newer edits before copying anything back. A stopped initial copy may leave a Rusty Fork pending folder."),
            Section("Retire a project", "Review discard lists what will be retained. DISCARD renames the entire working folder beside itself and retires the project. It never deletes the copy, backups or original, and does not free space."),
            Card(new StackPanel
            {
                Spacing = 6, Children =
                {
                    Heading("Keyboard shortcuts"),
                    Columns(Hint("Filter changes"), RustyUi.Badge("Ctrl+F")),
                    Columns(Hint("Preview copy or review merge"), RustyUi.Badge("Ctrl+Enter")),
                    Columns(Hint("Previous / next path"), RustyUi.Badge("Alt+Left / Alt+Right")),
                    Columns(Hint("Previous / next change"), RustyUi.Badge("Shift+F7 / F7")),
                    Columns(Hint("Back or cancel a read"), RustyUi.Badge("Esc")),
                    Columns(Hint("Toggle sidebar"), RustyUi.Badge("Ctrl+B")),
                    Columns(Hint("Worksets"), RustyUi.Badge("Ctrl+Alt+J"))
                }
            })
        }, 345, 2);
        return ForkPage(topics);
    }

    private Task SavedBackup()
    {
        if (projects.SelectedIndex < 0) { Notify("Select a saved project."); return Task.CompletedTask; }
        return ReadBackup(library[projects.SelectedIndex].GetProperty("backup").GetString() ?? "");
    }

    private async Task ChooseBackup()
    {
        if (await OpenFolderAsync() is string path) await ReadBackup(path);
    }

    private Task ReadBackup(string path) => ForkTask("Checking backup and reading its receipt…", async () =>
    {
        if (path.Length == 0) { Notify("No completed merge backup for this project yet."); return; }
        var data = await CallAsync(new { op = "receipt", path });
        openedBackup = data.GetProperty("path").GetString() ?? "";
        backupLocation.Text = openedBackup + (data.GetProperty("truncated").GetBoolean()
            ? "\nShowing the first 1 MiB. The full receipt is in Review.txt." : "");
        receipt.Text = data.GetProperty("text").GetString() ?? "";
        receipt.Visibility = backupPanel.Visibility = Visibility.Visible;
        GoTo(4);
    });

    private Task Section(string section) => ForkTask("Checking the selected backup…", async () =>
        await ShowFolder(await CallAsync(new { op = "section", path = openedBackup, section })));
}
