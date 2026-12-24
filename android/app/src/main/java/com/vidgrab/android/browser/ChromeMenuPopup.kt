package com.vidgrab.android.browser

import android.content.Context
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.CheckBox
import android.widget.ImageButton
import android.widget.PopupWindow
import android.widget.TextView
import androidx.core.view.isVisible
import com.vidgrab.android.R

/**
 * Authentic Chrome Android 3-dot overflow menu with the signature 5-icon top action strip
 * (Back, Forward, Bookmark, Site Info, Reload/Stop) and clean browser + VidGrab Extension actions.
 */
object ChromeMenuPopup {
    data class State(
        val canGoBack: Boolean,
        val canGoForward: Boolean,
        val isBookmarked: Boolean,
        val isLoading: Boolean,
        val hasHttpUrl: Boolean,
        val desktopMode: Boolean,
        val activeDownloadsCount: Int
    )

    interface Listener {
        fun onBack()
        fun onForward()
        fun onToggleBookmark()
        fun onSiteInfo()
        fun onReloadOrStop()
        fun onNewTab()
        fun onNewIncognitoTab()
        fun onOpenDownloads()
        fun onOpenBookmarks()
        fun onOpenHistory()
        fun onFindInPage()
        fun onToggleDesktopSite()
        fun onSharePage()
        fun onOpenExtensionTools()
    }

    fun show(context: Context, anchor: View, state: State, listener: Listener): PopupWindow {
        val content = LayoutInflater.from(context).inflate(R.layout.popup_chrome_menu, null)
        val widthPx = (272 * context.resources.displayMetrics.density).toInt()
        val popup = PopupWindow(
            content,
            widthPx,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            true
        ).apply {
            isOutsideTouchable = true
            elevation = 16f
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
        }

        val btnBack = content.findViewById<ImageButton>(R.id.menu_action_back)
        val btnForward = content.findViewById<ImageButton>(R.id.menu_action_forward)
        val btnBookmark = content.findViewById<ImageButton>(R.id.menu_action_bookmark)
        val btnInfo = content.findViewById<ImageButton>(R.id.menu_action_info)
        val btnReload = content.findViewById<ImageButton>(R.id.menu_action_reload)

        btnBack.isEnabled = state.canGoBack
        btnBack.alpha = if (state.canGoBack) 1.0f else 0.35f
        btnForward.isEnabled = state.canGoForward
        btnForward.alpha = if (state.canGoForward) 1.0f else 0.35f
        btnBookmark.isEnabled = state.hasHttpUrl
        btnBookmark.alpha = if (state.hasHttpUrl) 1.0f else 0.35f
        btnBookmark.setImageResource(
            if (state.isBookmarked) R.drawable.ic_star_filled_24 else R.drawable.ic_star_outline_24
        )
        btnReload.setImageResource(if (state.isLoading) R.drawable.ic_close_24 else R.drawable.ic_reload_24)

        btnBack.setOnClickListener { popup.dismiss(); listener.onBack() }
        btnForward.setOnClickListener { popup.dismiss(); listener.onForward() }
        btnBookmark.setOnClickListener { popup.dismiss(); listener.onToggleBookmark() }
        btnInfo.setOnClickListener { popup.dismiss(); listener.onSiteInfo() }
        btnReload.setOnClickListener { popup.dismiss(); listener.onReloadOrStop() }

        val dlBadge = content.findViewById<TextView>(R.id.tv_menu_downloads_badge)
        dlBadge.isVisible = state.activeDownloadsCount > 0
        dlBadge.text = state.activeDownloadsCount.toString()

        content.findViewById<CheckBox>(R.id.cb_menu_desktop).isChecked = state.desktopMode

        val findRow = content.findViewById<View>(R.id.menu_item_find)
        findRow.isEnabled = state.hasHttpUrl
        findRow.alpha = if (state.hasHttpUrl) 1.0f else 0.4f

        val shareRow = content.findViewById<View>(R.id.menu_item_share)
        shareRow.isEnabled = state.hasHttpUrl
        shareRow.alpha = if (state.hasHttpUrl) 1.0f else 0.4f

        content.findViewById<View>(R.id.menu_item_new_tab).setOnClickListener { popup.dismiss(); listener.onNewTab() }
        content.findViewById<View>(R.id.menu_item_incognito).setOnClickListener { popup.dismiss(); listener.onNewIncognitoTab() }
        content.findViewById<View>(R.id.menu_item_downloads).setOnClickListener { popup.dismiss(); listener.onOpenDownloads() }
        content.findViewById<View>(R.id.menu_item_bookmarks).setOnClickListener { popup.dismiss(); listener.onOpenBookmarks() }
        content.findViewById<View>(R.id.menu_item_history).setOnClickListener { popup.dismiss(); listener.onOpenHistory() }
        findRow.setOnClickListener { popup.dismiss(); listener.onFindInPage() }
        content.findViewById<View>(R.id.menu_item_desktop).setOnClickListener { popup.dismiss(); listener.onToggleDesktopSite() }
        shareRow.setOnClickListener { popup.dismiss(); listener.onSharePage() }
        content.findViewById<View>(R.id.menu_item_extension_tools).setOnClickListener { popup.dismiss(); listener.onOpenExtensionTools() }

        val xOff = -(widthPx - anchor.width + (6 * context.resources.displayMetrics.density).toInt())
        popup.showAsDropDown(anchor, xOff, 4)
        return popup
    }
}
