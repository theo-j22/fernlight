using System.Diagnostics.CodeAnalysis;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace Fernlight.App.Services;

internal static class NativeTypes
{
    /// <summary>
    /// Keeps these controls recognisable in native code. Without this, the build may drop what "is" and "as" need, and
    /// a control that WinUI hands over looks like one of its base types.
    /// </summary>
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ButtonBase))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Button))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(DropDownButton))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(HyperlinkButton))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(RepeatButton))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ToggleButton))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(CheckBox))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(RadioButton))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ComboBox))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ToggleSwitch))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(NavigationViewItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MenuFlyoutItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Image))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ToolTip))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MenuFlyoutItemBase))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MenuFlyoutSubItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(RadioMenuFlyoutItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ToggleMenuFlyoutItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ComboBoxItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ListViewItem))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Slider))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(TextBox))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MenuFlyout))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Flyout))]
    public static void Keep() { }
}
