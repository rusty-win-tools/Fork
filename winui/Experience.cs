using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly List<(ScrollViewer Body, StackPanel Activity, ProgressBar Bar, TextBlock Label, Button Cancel)> forkPages = [];
    private readonly DispatcherTimer watcher = new() { Interval = TimeSpan.FromSeconds(2) };
    private readonly DispatcherTimer filterDelay = new() { Interval = TimeSpan.FromMilliseconds(220) };
    private readonly TextBox source = new() { Header = "Original folder", PlaceholderText = "Choose, drop or paste an existing local folder", MaxLength = 4096 };
    private readonly TextBox parent = new() { Header = "Parent for the working copy", MaxLength = 4096 };
    private readonly TextBox name = new() { Header = "New working folder name", MaxLength = 255 };
    private readonly ListView projects = new() { MaxHeight = 190 };
    private readonly TextBlock projectDetails = PathText("");
    private readonly TextBlock warnings = PathText("");
    private readonly TextBlock projectSummary = PathText("Open a saved project or create a working copy first.");
    private readonly TextBlock watchStatus = PathText("");
    private readonly StackPanel openLocations = new() { Orientation = Orientation.Horizontal, Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly StackPanel changes = new() { Spacing = 10, Visibility = Visibility.Collapsed };
    private readonly ContentControl snapshot = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly TextBox query = new() { PlaceholderText = "Search relative paths" };
    private readonly ComboBox filter = new()
    {
        Items = { "Differences", "Copy changed", "Original changed", "Conflicts", "All paths" }, SelectedIndex = 0
    };
    private readonly ComboBox direction = new() { Items = { "Copy → Original", "Original → Copy" }, SelectedIndex = 0 };
    private readonly ListView entries = new() { Height = 270 };
    private readonly TextBlock rowInfo = PathText("");
    private readonly TextBlock changeRange = PathText("");
    private readonly HashSet<int> selected = [];
    private JsonElement[] library = [], shown = [];
    private string projectId = "", activeQuery = "";
    private int offset, total, activeFilter, changeRequest;
    private ulong revision;
    private bool forkBusy, polling, canCancel, foldersMatch;

    private static TextBlock PathText(string text) => new()
    {
        Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true, VerticalAlignment = VerticalAlignment.Center
    };

    private static StackPanel Commands(params FrameworkElement[] items)
    {
        var bar = new StackPanel { Spacing = 8, Orientation = Orientation.Horizontal };
        foreach (var item in items) bar.Children.Add(item);
        return bar;
    }

    private static Grid Columns(FrameworkElement left, FrameworkElement right, bool equal = false)
    {
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = equal ? new GridLength(1, GridUnitType.Star) : GridLength.Auto });
        Grid.SetColumn(right, 1);
        grid.Children.Add(left);
        grid.Children.Add(right);
        return grid;
    }

    private Button Local(string label, Action work) => ActionButton(label, () => { work(); return Task.CompletedTask; });

    private Grid ForkPage(params FrameworkElement[] children)
    {
        var body = new StackPanel { Spacing = 12 };
        foreach (var child in children) body.Children.Add(child);
        var scroll = new ScrollViewer { Content = body, HorizontalScrollMode = ScrollMode.Disabled };
        var progress = new ProgressBar();
        var label = Caption("");
        label.VerticalAlignment = VerticalAlignment.Center;
        var cancel = ActionButton("Cancel", CancelJob);
        var activity = new StackPanel
        {
            Spacing = 8, Visibility = Visibility.Collapsed, Children = { Columns(label, cancel), progress }
        };
        forkPages.Add((scroll, activity, progress, label, cancel));
        var page = new Grid { RowSpacing = 8 };
        page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        page.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(scroll, 1);
        page.Children.Add(activity);
        page.Children.Add(scroll);
        return page;
    }

    private async Task ForkTask(string title, Func<Task> work)
    {
        if (forkBusy) return;
        filterDelay.Stop();
        changeRequest++;
        forkBusy = true;
        try
        {
            foreach (var page in forkPages)
            {
                page.Body.IsEnabled = false;
                page.Activity.Visibility = Visibility.Visible;
                page.Bar.IsIndeterminate = true;
                page.Label.Text = title;
                page.Cancel.Visibility = Visibility.Collapsed;
            }
            await work();
        }
        finally
        {
            forkBusy = false;
            foreach (var page in forkPages)
            {
                page.Body.IsEnabled = true;
                page.Activity.Visibility = Visibility.Collapsed;
                page.Bar.IsIndeterminate = false;
            }
        }
    }

    private async Task<JsonElement> Job(object request, bool writing = false)
    {
        await CallAsync(request);
        canCancel = !writing;
        foreach (var page in forkPages)
        {
            page.Cancel.Visibility = ShowIf(!writing);
            if (writing) page.Label.Text = "Verifying reviewed folders. Keep Fork open until the operation finishes.";
        }
        try
        {
            while (true)
            {
                var result = await CallAsync(new { op = "status" });
                if (!result.GetProperty("running").GetBoolean()) return result;
                string? label = result.GetProperty("label").GetString();
                if (!string.IsNullOrWhiteSpace(label))
                    foreach (var page in forkPages) page.Label.Text = label;
                await Task.Delay(175);
            }
        }
        finally
        {
            canCancel = false;
            foreach (var page in forkPages) page.Cancel.Visibility = Visibility.Collapsed;
        }
    }

    private void BuildPages()
    {
        ReceivePathsAsync = ReviewForkInputs;
        CanClosePreviewAsync = async () =>
        {
            if (forkBusy)
            {
                Notify("Wait for the operation to finish. Read-only scans can be cancelled.");
                return false;
            }
            return (token == 0 && selected.Count == 0 && name.Text.Length == 0 && source.Text.Length == 0 && parent.Text.Length == 0)
                || await ConfirmAsync("Close Fork?", "Unsaved folder choices, selections and reviews will be lost. Saved projects and files will not change.", "Close");
        };
        AddPage("Projects", "\uE8B7", ProjectsPage(), LoadProjects);
        AddPage("Changes", "\uE8AB", ChangesPage());
        AddPage("Inspect", "\uE8A1", InspectPage());
        AddPage("Review", "\uE73A", ReviewPage());
        AddPage("Recovery", "\uE777", RecoveryPage());
        AddPage("Guide", "\uE82D", ForkGuide());
        RegisterForkCommands();
        watcher.Tick += async (_, _) =>
        {
            if (revision == 0 || polling || forkBusy) return;
            polling = true;
            var id = revision;
            try
            {
                var stale = await CallAsync(new { op = "stale", revision = id });
                if (!forkBusy && revision == id && stale.GetBoolean()) ExpireScan();
            }
            catch (PreviewException) { if (!forkBusy && revision == id) ExpireScan(); }
            catch (OperationCanceledException) { watcher.Stop(); }
            finally { polling = false; }
        };
    }

    partial void OnPreviewClosed()
    {
        watcher.Stop();
        filterDelay.Stop();
        columnDelay.Stop();
    }

    private Grid ProjectsPage()
    {
        foreach (var field in new[] { source, parent, name })
        {
            field.TextChanged += (_, _) => { if (required == "CREATE") ClearReview(); };
        }
        var chooseParent = ActionButton("Choose copy parent", async () =>
        {
            if (await OpenFolderAsync() is not string folder) return;
            if (source.Text.Length == 0) { Notify("Choose an original first."); return; }
            if (name.Text.Length == 0) await ReviewForkInputs([source.Text, folder]);
            else
            {
                if (name.Text.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) { Notify("Enter a folder name, not a path."); return; }
                await StageForkInputs([source.Text, Path.Combine(folder, name.Text)], false);
            }
        });
        AutomationProperties.SetName(projects, "Saved working copies");
        projects.SelectionChanged += (_, _) =>
        {
            if (projects.SelectedIndex >= 0) projectDetails.Text = ProjectLabel(library[projects.SelectedIndex]);
        };
        return ForkPage(Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Heading("Independent working copy"), PathText("Drop an original folder, optionally followed by its copy’s parent. Hidden files and empty folders are included. No links or existing destinations."),
                Columns(source, ActionButton("Select original", PickOriginal)), Columns(parent, chooseParent),
                Columns(name, ActionButton("Preview full copy", PreviewCopy, true)),
                Commands(ActionButton("Suggest location", () => ReviewForkInputs([source.Text])), ActionButton("Clear", ClearDraft)),
                Caption("Ctrl+O  Choose original     Ctrl+Enter  Preview     F5  Refresh projects")
            }
        }), Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Columns(Heading("Saved projects"), ActionButton("Refresh", LoadProjects)), warnings, projects, projectDetails,
                Commands(ActionButton("Open and rescan", OpenProject), ActionButton("Original", () => OpenSaved(0)),
                    ActionButton("Working copy", () => OpenSaved(1)), ActionButton("Last backup", SavedBackup))
            }
        }), retainedPanel);
    }

    private static string ProjectLabel(JsonElement info)
    {
        string label = $"Original: {info.GetProperty("source").GetString()}\nWorking copy: {info.GetProperty("copy").GetString()}";
        if (info.GetProperty("backup").GetString() is string backup) label += $"\nLast backup: {backup}";
        return label;
    }

    private Task LoadProjects() => ForkTask("Reading project records…", ReadProjects);

    private async Task ReadProjects()
    {
        var result = await CallAsync(new { op = "projects" });
        warnings.Text = string.Join("\n", result.GetProperty("warnings").EnumerateArray().Select(item => item.GetString()));
        warnings.Visibility = ShowIf(warnings.Text.Length > 0);
        var id = projects.SelectedIndex >= 0 ? library[projects.SelectedIndex].GetProperty("project").GetString() : projectId;
        projects.Items.Clear();
        library = result.GetProperty("projects").EnumerateArray().ToArray();
        foreach (var project in library) projects.Items.Add(SavedProjectRow(project));
        if (library.Length == 0) projectDetails.Text = "No projects in this preview yet.";
        else projects.SelectedIndex = Math.Max(0, Array.FindIndex(library, item => item.GetProperty("project").GetString() == id));
    }

    private Task PreviewCopy() => ForkTask("Checking the original and destination…", async () =>
    {
        if (!await CanReplaceReview()) return;
        var plan = await Job(new { op = "previewCopy", source = source.Text, parent = parent.Text, name = name.Text });
        string message = $"From: {plan.GetProperty("source").GetString()}\nTo: {plan.GetProperty("copy").GetString()}\n\n"
            + $"{plan.GetProperty("files").GetInt32():N0} files  ·  {plan.GetProperty("folders").GetInt32():N0} folders  ·  {plan.GetProperty("bytes").GetUInt64():N0} bytes\n\n"
            + "A full independent copy will be created and verified. Existing folders will not be replaced. Allow enough free space for all files.";
        ShowReview(plan, message);
        await LoadActions(token, 0);
    });

    private Task OpenProject()
    {
        if (projects.SelectedIndex < 0) { Notify("Select a saved project."); return Task.CompletedTask; }
        return ScanProject(library[projects.SelectedIndex].GetProperty("project").GetString() ?? "");
    }

    private Task Rescan() => ScanProject(projectId);

    private Task ScanProject(string id) => ForkTask("Checking both folders…", async () =>
    {
        if (id.Length == 0) { Notify("Open a saved project first."); return; }
        if ((selected.Count > 0 || token != 0) && !await ConfirmAsync("Replace the current comparison?",
            "A successful scan will clear the current selection and pending review. Files will not change.", "Rescan")) return;
        var result = await Job(new { op = "open", project = id });
        ClearScan();
        await ShowSession(result);
    });

    private void ClearScan()
    {
        watcher.Stop();
        filterDelay.Stop();
        changeRequest++;
        revision = 0;
        selected.Clear();
        entries.Items.Clear();
        shown = [];
        changes.Visibility = Visibility.Collapsed;
        openLocations.Visibility = Visibility.Collapsed;
        projectSummary.Text = "Open a project or rescan to refresh the file list.";
        projectSummary.ContextFlyout = null;
        watchStatus.Text = "";
        ClearReview();
        ClearInspection();
    }

    private void ExpireScan()
    {
        watcher.Stop();
        filterDelay.Stop();
        changeRequest++;
        revision = 0;
        snapshot.IsEnabled = false;
        openLocations.Visibility = Visibility.Collapsed;
        ClearInspection();
        if (required != "CREATE") ClearReview();
        if (hostIndex == 2 || (hostIndex == 3 && required != "CREATE")) GoTo(1);
        watchStatus.Text = "Files changed. These results and checks are now read-only. Rescan to compare again.";
        Notify("Files changed. Rescan the project on Changes.", InfoBarSeverity.Warning);
    }

    private async Task ShowSession(JsonElement data)
    {
        var info = data.GetProperty("info");
        projectId = info.GetProperty("project").GetString() ?? "";
        revision = data.GetProperty("revision").GetUInt64();
        lastBackup = info.GetProperty("backup").GetString() ?? "";
        foldersMatch = data.GetProperty("copy").GetInt32() == 0 && data.GetProperty("original").GetInt32() == 0
            && data.GetProperty("conflicts").GetInt32() == 0;
        projectSummary.Text = ProjectLabel(info) + $"\n{data.GetProperty("count").GetInt32():N0} paths  ·  "
            + $"{data.GetProperty("copy").GetInt32():N0} copy changes  ·  {data.GetProperty("original").GetInt32():N0} original changes  ·  "
            + $"{data.GetProperty("conflicts").GetInt32():N0} conflicts";
        var menu = new MenuFlyout();
        menu.Items.Add(ForkMenu("Copy original folder path", () => CopyForkText(info.GetProperty("source").GetString() ?? "")));
        menu.Items.Add(ForkMenu("Copy working folder path", () => CopyForkText(info.GetProperty("copy").GetString() ?? "")));
        projectSummary.ContextFlyout = menu;
        watchStatus.Text = data.GetProperty("watched").GetBoolean()
            ? "Watching for edits. Rescan after changing files." : "Live notifications unavailable. Both trees will still be rechecked before any write.";
        query.Text = "";
        filter.SelectedIndex = direction.SelectedIndex = 0;
        snapshot.IsEnabled = true;
        changes.Visibility = Visibility.Visible;
        openLocations.Visibility = Visibility.Visible;
        openLocations.Children[2].Visibility = ShowIf(lastBackup.Length > 0);
        watcher.Start();
        GoTo(1);
        await LoadChanges(0, 0, "");
    }

    private Grid ChangesPage()
    {
        openLocations.Children.Add(ActionButton("Open working copy", () => OpenLocation(1)));
        openLocations.Children.Add(ActionButton("Original folder", () => OpenLocation(0)));
        openLocations.Children.Add(ActionButton("Last backup", () => ReadBackup(lastBackup)));
        AutomationProperties.SetName(query, "Filter changes by path");
        AutomationProperties.SetName(filter, "Change type");
        AutomationProperties.SetName(direction, "Merge direction");
        AutomationProperties.SetName(entries, "Original and working copy changes");
        entries.SelectionChanged += (_, _) =>
        {
            if (entries.SelectedIndex >= 0) rowInfo.Text = ItemDescription(shown[entries.SelectedIndex]);
        };
        direction.SelectionChanged += (_, _) =>
        {
            if (inspectDirection.SelectedIndex != direction.SelectedIndex) inspectDirection.SelectedIndex = direction.SelectedIndex;
            ClearSelection();
        };
        query.KeyDown += async (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter) { e.Handled = true; await GuardAsync(Search); }
        };
        query.TextChanged += (_, _) =>
        {
            if (forkBusy || revision == 0) return;
            changeRequest++;
            filterDelay.Stop();
            filterDelay.Start();
        };
        filterDelay.Tick += async (_, _) =>
        {
            filterDelay.Stop();
            if (revision != 0 && !forkBusy && hostIndex == 1)
                await GuardAsync(() => LoadChanges(0, filter.SelectedIndex, query.Text, true));
        };
        filter.SelectionChanged += async (_, _) =>
        {
            if (!forkBusy && revision != 0 && filter.SelectedIndex >= 0) await GuardAsync(Search);
        };
        entries.IsItemClickEnabled = true;
        entries.ItemClick += async (_, args) =>
        {
            if (forkBusy || revision == 0) return;
            entries.SelectedItem = args.ClickedItem;
            await GuardAsync(Inspect);
        };
        var pages = Commands(ActionButton("Previous", () => PageChanges(-100)), ActionButton("Next", () => PageChanges(100)));
        var actions = Commands(ActionButton("Select incoming", Incoming), Local("Clear checks", ClearSelection),
            ActionButton("Review merge", ReviewMerge, true));
        changes.Children.Add(Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Row(filter, query, Commands(ActionButton("Filter", Search), ActionButton("Reset", ResetFilter))), Columns(changeRange, pages), entries,
                Columns(Heading("Selected path"), ActionButton("Inspect path", Inspect)), rowInfo
            }
        }));
        changes.Children.Add(Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Heading("Merge direction"), direction, actions,
                PathText("Select incoming checks all matching sending-side edits, including removals. Conflicts are excluded. A checked folder does not select children.")
            }
        }));
        changes.Children.Add(ActionButton("Review discard…", ReviewDiscard));
        snapshot.Content = changes;
        return ForkPage(Card(new StackPanel { Spacing = 8, Children =
        {
            Columns(Heading("Project snapshot"), ActionButton("Rescan", Rescan)), projectSummary, openLocations, watchStatus
        } }), snapshot);
    }

    private Task OpenLocation(int side) => ForkTask("Checking the selected folder…", async () =>
    {
        var path = await CallAsync(new { op = "folder", revision, side });
        await ShowFolder(path);
    });

    private Task Search() => ForkTask("Filtering paths…", () => LoadChanges(0, filter.SelectedIndex, query.Text));

    private Task ResetFilter() => ForkTask("Resetting filters…", async () =>
    {
        query.Text = "";
        filter.SelectedIndex = 0;
        await LoadChanges(0, 0, "");
    });

    private Task PageChanges(int step)
    {
        int next = offset + step;
        return next < 0 || next >= total ? Task.CompletedTask
            : ForkTask("Reading paths…", () => LoadChanges(next, activeFilter, activeQuery));
    }

    private async Task LoadChanges(int start, int mode, string search, bool typing = false)
    {
        int request = ++changeRequest;
        var data = await CallAsync(new { op = "changes", revision, offset = start, filter = mode, query = search });
        if (request != changeRequest || hostClosing || (typing && hostIndex != 1)) return;
        total = data.GetProperty("total").GetInt32();
        offset = start;
        activeFilter = mode;
        activeQuery = search;
        shown = data.GetProperty("rows").EnumerateArray().ToArray();
        DisplayChanges();
    }

    private static string ItemDescription(JsonElement item)
    {
        var values = item.GetProperty("details");
        return $"{item.GetProperty("name").GetString()}  ·  {item.GetProperty("status").GetString()}\n"
            + $"Original: {values[0].GetString()}\nCopy: {values[1].GetString()}\nBase: {values[2].GetString()}";
    }

    private void ShowRange()
    {
        string range = total > 0 ? $"{offset + 1:N0}–{offset + shown.Length:N0} of {total:N0}"
            : foldersMatch && activeFilter == 0 && activeQuery.Length == 0 ? "Folders match." : "No matching paths.";
        changeRange.Text = $"{range}  ·  {selected.Count:N0} checked across filters";
    }

    private void DisplayChanges()
    {
        int prior = entries.SelectedIndex;
        entries.Items.Clear();
        rowInfo.Text = total == 0 ? "Rescan after making edits. Choose All paths to inspect matching entries." : "Select a path for details.";
        foreach (var item in shown)
        {
            int index = item.GetProperty("index").GetInt32();
            var key = item.GetProperty("name").GetString() ?? "";
            var check = new CheckBox
            {
                IsEnabled = item.GetProperty("selectable").GetBoolean(), IsChecked = selected.Contains(index), MinWidth = 32
            };
            AutomationProperties.SetName(check, $"Include {key} in the merge review");
            check.Click += (_, _) =>
            {
                if (check.IsChecked == true) selected.Add(index);
                else selected.Remove(index);
                InvalidateMerge();
                ShowRange();
            };
            var sizes = item.GetProperty("sizes");
            var body = new StackPanel
            {
                Children = { new TextBlock { Text = key, TextTrimming = TextTrimming.CharacterEllipsis },
                    Caption($"Original: {sizes[0].GetString()}    Copy: {sizes[1].GetString()}") }
            };
            var state = item.GetProperty("status").GetString() ?? "";
            var row = new ListViewItem
            {
                Content = Row(check, body, Caption(state)), HorizontalContentAlignment = HorizontalAlignment.Stretch
            };
            ChangeMenu(row, item);
            ToolTipService.SetToolTip(row, ItemDescription(item));
            AutomationProperties.SetName(row, $"{key}, {state}");
            entries.Items.Add(row);
        }
        if (shown.Length > 0) entries.SelectedIndex = Math.Clamp(prior, 0, shown.Length - 1);
        ShowRange();
    }

    private void ClearSelection()
    {
        selected.Clear();
        InvalidateMerge();
        DisplayChanges();
    }

    private void InvalidateMerge()
    {
        if (required is "MERGE" or "OVERRIDE") ClearReview();
        inspectCheck.IsChecked = selected.Contains(inspected);
    }

    private Task Incoming() => ForkTask("Selecting matching incoming changes…", async () =>
    {
        if (activeFilter != filter.SelectedIndex || activeQuery != query.Text) await LoadChanges(0, filter.SelectedIndex, query.Text);
        var ids = await CallAsync(new { op = "incoming", revision, filter = activeFilter, query = activeQuery, reverse = direction.SelectedIndex == 1 });
        selected.Clear();
        selected.UnionWith(ids.EnumerateArray().Select(id => id.GetInt32()));
        InvalidateMerge();
        DisplayChanges();
        Notify(selected.Count == 0 ? "No incoming edits in this filter. Conflicts and destination changes are excluded."
            : $"Checked {selected.Count:N0} incoming paths, including any removals. Review the destination before applying.");
    });
}
