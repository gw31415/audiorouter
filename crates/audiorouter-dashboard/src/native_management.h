#pragma once
#import <AppKit/AppKit.h>

// Both managers supply a flipped content view. Keep the two panes in its
// coordinate system so the search field and the action strip stay anchored.
static inline NSSplitView *ARManagementSplit(NSView *parent, id<NSSplitViewDelegate> delegate) {
    NSSplitView *split=[[NSSplitView alloc] initWithFrame:parent.bounds];
    split.vertical=YES;
    split.dividerStyle=NSSplitViewDividerStyleThin;
    split.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
    CGFloat w=NSWidth(parent.bounds), h=NSHeight(parent.bounds), left=230;
    NSView *sidebar=[[[parent class] alloc] initWithFrame:NSMakeRect(0,0,left,h)];
    NSView *detail=[[[parent class] alloc] initWithFrame:NSMakeRect(0,0,w-left-split.dividerThickness,h)];
    [split addSubview:sidebar];
    [split addSubview:detail];
    split.delegate=delegate;
    [parent addSubview:split];
    [split adjustSubviews];
    NSVisualEffectView *material=[[NSVisualEffectView alloc] initWithFrame:sidebar.bounds];
    material.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
    material.material=NSVisualEffectMaterialSidebar;
    material.blendingMode=NSVisualEffectBlendingModeBehindWindow;
    [sidebar addSubview:material];
    return split;
}

static inline NSArray<NSButton *> *ARManagementBar(NSView *sidebar, BOOL plus, id target, SEL action) {
    CGFloat top=NSHeight(sidebar.bounds)-26;
    NSBox *separator=[[NSBox alloc] initWithFrame:NSMakeRect(0,top,NSWidth(sidebar.bounds),1)];
    separator.boxType=NSBoxSeparator;
    separator.autoresizingMask=NSViewWidthSizable|NSViewMinYMargin;
    [sidebar addSubview:separator];
    if (plus) {
        NSBox *divider=[[NSBox alloc] initWithFrame:NSMakeRect(31,top+6,1,14)];
        divider.boxType=NSBoxSeparator;
        divider.autoresizingMask=NSViewMinYMargin;
        [sidebar addSubview:divider];
    }
    NSImage *minus=[NSImage imageNamed:NSImageNameRemoveTemplate];
    NSArray *images=plus?@[[NSImage imageNamed:NSImageNameAddTemplate],minus]:@[minus];
    NSMutableArray *buttons=[NSMutableArray array];
    for (NSImage *image in images) {
        NSButton *button=[NSButton buttonWithImage:image target:target action:action];
        button.bordered=NO;
        button.controlSize=NSControlSizeSmall;
        button.frame=NSMakeRect(3+28*buttons.count,top+1,28,25);
        button.autoresizingMask=NSViewMinYMargin;
        [sidebar addSubview:button];
        [buttons addObject:button];
    }
    return buttons;
}

static inline void ARManagementTable(NSTableView *table) {
    table.headerView=nil;
    table.style=NSTableViewStyleSourceList;
    table.rowHeight=38;
    table.backgroundColor=NSColor.clearColor;
    table.columnAutoresizingStyle=NSTableViewFirstColumnOnlyAutoresizingStyle;
}

static inline NSTableCellView *ARManagementCell(NSTableView *table, NSTableColumn *col,
                                                NSString *name, NSString *subtitle) {
    NSTableCellView *cell=[table makeViewWithIdentifier:col.identifier owner:table.delegate];
    if (!cell) {
        cell=[[NSTableCellView alloc] initWithFrame:NSMakeRect(0,0,col.width,table.rowHeight)];
        cell.identifier=col.identifier;
        NSTextField *title=[NSTextField labelWithString:@""];
        NSTextField *detail=[NSTextField labelWithString:@""];
        for (NSTextField *field in @[title,detail]) {
            field.lineBreakMode=NSLineBreakByTruncatingTail;
            field.maximumNumberOfLines=1;
            field.autoresizingMask=NSViewWidthSizable;
            [cell addSubview:field];
        }
        cell.textField=title;
        title.font=[NSFont systemFontOfSize:NSFont.systemFontSize];
        detail.font=[NSFont systemFontOfSize:NSFont.smallSystemFontSize];
        detail.textColor=NSColor.secondaryLabelColor;
    }
    NSTextField *detail=(NSTextField *)cell.subviews.lastObject;
    CGFloat w=NSWidth(cell.bounds)-16;
    cell.textField.frame=NSMakeRect(8,subtitle.length?18:10,w,18);
    detail.frame=NSMakeRect(8,2,w,16);
    cell.textField.stringValue=name?:@"";
    detail.stringValue=subtitle?:@"";
    cell.toolTip=subtitle.length?[NSString stringWithFormat:@"%@\n%@",name,subtitle]:name;
    cell.accessibilityLabel=cell.toolTip;
    return cell;
}
