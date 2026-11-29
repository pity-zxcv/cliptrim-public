# Inspect and drive the Highlight window through Windows UI Automation.
# Examples:
#   powershell -File tools/uia-probe.ps1 -Operation tree -OutPath tree.json
#   powershell -File tools/uia-probe.ps1 -Operation invoke -AutomationId hl.kill-make-clip
#   powershell -File tools/uia-probe.ps1 -Operation setvalue -AutomationId hl.kill-pre -NumericValue 4.0

param(
    [ValidateSet("tree", "invoke", "setvalue", "select", "focus")]
    [string]$Operation = "tree",
    [string]$AutomationId = "",
    [double]$NumericValue = 0,
    [string]$Value = "",
    [string]$OutPath = "",
    [ValidateSet("control", "raw")]
    [string]$View = "control",
    [int]$MaxDepth = 14,
    [int]$MaxNodes = 1200
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

function Find-HighlightWindow {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $exact = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty, "Highlight")
    $window = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $exact)
    if ($null -ne $window) { return $window }

    $all = $root.FindAll([System.Windows.Automation.TreeScope]::Children,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($candidate in $all) {
        $name = $candidate.Current.Name
        if ($name -like "Highlight*") { return $candidate }
    }
    throw "Highlight window was not found"
}

function Pattern-Names($element) {
    $names = New-Object System.Collections.Generic.List[string]
    $patterns = @(
        @([System.Windows.Automation.InvokePattern]::Pattern, "Invoke"),
        @([System.Windows.Automation.RangeValuePattern]::Pattern, "RangeValue"),
        @([System.Windows.Automation.ValuePattern]::Pattern, "Value"),
        @([System.Windows.Automation.SelectionItemPattern]::Pattern, "SelectionItem"),
        @([System.Windows.Automation.SelectionPattern]::Pattern, "Selection"),
        @([System.Windows.Automation.TogglePattern]::Pattern, "Toggle"),
        @([System.Windows.Automation.ExpandCollapsePattern]::Pattern, "ExpandCollapse")
    )
    foreach ($entry in $patterns) {
        $patternObject = $null
        if ($element.TryGetCurrentPattern($entry[0], [ref]$patternObject)) {
            $names.Add($entry[1]) | Out-Null
        }
    }
    return $names.ToArray()
}

function Node-Info($element, [int]$depth) {
    $current = $element.Current
    $rect = $current.BoundingRectangle
    $info = [ordered]@{
        depth = $depth
        name = $current.Name
        automationId = $current.AutomationId
        controlType = $current.ControlType.ProgrammaticName
        className = $current.ClassName
        isEnabled = $current.IsEnabled
        isKeyboardFocusable = $current.IsKeyboardFocusable
        hasKeyboardFocus = $current.HasKeyboardFocus
        x = [Math]::Round($rect.X, 2)
        y = [Math]::Round($rect.Y, 2)
        width = [Math]::Round($rect.Width, 2)
        height = [Math]::Round($rect.Height, 2)
        patterns = (Pattern-Names $element)
    }
    $rangeObject = $null
    if ($element.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$rangeObject)) {
        $range = [System.Windows.Automation.RangeValuePattern]$rangeObject
        $info.rangeValue = $range.Current.Value
        $info.rangeMinimum = $range.Current.Minimum
        $info.rangeMaximum = $range.Current.Maximum
        $info.rangeSmallChange = $range.Current.SmallChange
    }
    $selectionObject = $null
    if ($element.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectionObject)) {
        $selection = [System.Windows.Automation.SelectionItemPattern]$selectionObject
        $info.isSelected = $selection.Current.IsSelected
    }
    return $info
}

function Find-ByAutomationId($window, [string]$id) {
    if ([string]::IsNullOrWhiteSpace($id)) { throw "AutomationId is required for this operation" }
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    $element = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
    if ($null -eq $element) { throw "AutomationId not found: $id" }
    return $element
}

function Write-Result($result) {
    $json = $result | ConvertTo-Json -Depth 8
    if ($OutPath) {
        $parent = Split-Path $OutPath -Parent
        if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
        [System.IO.File]::WriteAllText($OutPath, $json, [System.Text.Encoding]::UTF8)
    }
    Write-Output $json
}

$window = Find-HighlightWindow

if ($Operation -eq "tree") {
    $nodes = New-Object System.Collections.Generic.List[object]
    $count = 0
    $walker = if ($View -eq "raw") {
        [System.Windows.Automation.TreeWalker]::RawViewWalker
    } else {
        [System.Windows.Automation.TreeWalker]::ControlViewWalker
    }
    function Walk($element, [int]$depth) {
        if ($depth -gt $MaxDepth -or $script:count -ge $MaxNodes) { return }
        $script:count++
        $script:nodes.Add((Node-Info $element $depth)) | Out-Null
        $child = $walker.GetFirstChild($element)
        while ($null -ne $child -and $script:count -lt $MaxNodes) {
            Walk $child ($depth + 1)
            $child = $walker.GetNextSibling($child)
        }
    }
    Walk $window 0
    Write-Result ([ordered]@{
        window = $window.Current.Name
        count = $nodes.Count
        nodes = $nodes.ToArray()
    })
    exit 0
}

$target = Find-ByAutomationId $window $AutomationId
$before = Node-Info $target 0

switch ($Operation) {
    "invoke" {
        $patternObject = $null
        if (-not $target.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$patternObject)) {
            throw "Invoke pattern is not available: $AutomationId"
        }
        ([System.Windows.Automation.InvokePattern]$patternObject).Invoke()
    }
    "setvalue" {
        $rangeObject = $null
        $valueObject = $null
        if ($target.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$rangeObject)) {
            ([System.Windows.Automation.RangeValuePattern]$rangeObject).SetValue($NumericValue)
        } elseif ($target.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$valueObject)) {
            ([System.Windows.Automation.ValuePattern]$valueObject).SetValue($Value)
        } else {
            throw "Value/RangeValue pattern is not available: $AutomationId"
        }
    }
    "select" {
        $selectionObject = $null
        if ($target.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectionObject)) {
            ([System.Windows.Automation.SelectionItemPattern]$selectionObject).Select()
        } else {
            $invokeObject = $null
            if (-not $target.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$invokeObject)) {
                throw "SelectionItem/Invoke pattern is not available: $AutomationId"
            }
            ([System.Windows.Automation.InvokePattern]$invokeObject).Invoke()
        }
    }
    "focus" {
        $target.SetFocus()
    }
}

Start-Sleep -Milliseconds 350
$after = Node-Info $target 0
Write-Result ([ordered]@{
    operation = $Operation
    automationId = $AutomationId
    before = $before
    after = $after
})
