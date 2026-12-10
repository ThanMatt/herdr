use super::*;

/// A client-only preview. Snapshot identity prevents Enter from using a reused workspace ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkspaceNavigationTarget {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) workspace_id: String,
    boot_id: String,
    generation: Option<u64>,
}

/// Display-only continuity while a direct focus request awaits its authoritative snapshot.
pub(super) struct PendingWorkspaceHighlight {
    pub(super) target: WorkspaceNavigationTarget,
    pub(super) request_id: String,
    expires_at: std::time::Instant,
}

impl WorkspaceNavigationTarget {
    pub(super) fn matches(&self, endpoint_id: &ClientEndpointId, workspace_id: &str) -> bool {
        &self.endpoint_id == endpoint_id && self.workspace_id == workspace_id
    }
}

impl ClientShellState {
    pub(crate) fn tick_workspace_highlight(&mut self, now: std::time::Instant) -> bool {
        if self
            .pending_workspace_highlight
            .as_ref()
            .is_some_and(|pending| now >= pending.expires_at)
        {
            self.pending_workspace_highlight = None;
            return true;
        }
        false
    }

    pub(super) fn reconcile_pending_workspace_highlight(&mut self) {
        if self
            .pending_workspace_highlight
            .as_ref()
            .is_some_and(|pending| {
                pending.target.endpoint_id != self.active_endpoint_id
                    || !self.navigation_target_valid(&pending.target)
                    || self.snapshot.as_deref().is_some_and(|snapshot| {
                        snapshot.focused_workspace_id.as_deref()
                            == Some(pending.target.workspace_id.as_str())
                    })
            })
        {
            self.pending_workspace_highlight = None;
        }
    }

    pub(super) fn navigation_target(
        &self,
        endpoint_id: &ClientEndpointId,
        workspace_id: &str,
    ) -> Option<WorkspaceNavigationTarget> {
        let endpoint = self
            .endpoints
            .iter()
            .find(|entry| &entry.endpoint_id == endpoint_id)?;
        let snapshot = endpoint.snapshot.as_deref()?;
        Some(WorkspaceNavigationTarget {
            endpoint_id: endpoint_id.clone(),
            workspace_id: workspace_id.to_owned(),
            boot_id: snapshot.boot_id.clone(),
            generation: endpoint.snapshot_generation,
        })
    }

    pub(super) fn focused_navigation_target(&self) -> Option<WorkspaceNavigationTarget> {
        let workspace_id = self.snapshot.as_deref()?.focused_workspace_id.as_deref()?;
        self.navigation_target(&self.active_endpoint_id, workspace_id)
    }

    pub(super) fn navigation_target_valid(&self, target: &WorkspaceNavigationTarget) -> bool {
        self.endpoints.iter().any(|endpoint| {
            endpoint.endpoint_id == target.endpoint_id
                && endpoint.status == ClientEndpointStatus::Online
                && endpoint.snapshot_generation == target.generation
                && endpoint.snapshot.as_deref().is_some_and(|snapshot| {
                    snapshot.boot_id == target.boot_id
                        && snapshot
                            .workspaces
                            .iter()
                            .any(|workspace| workspace.workspace_id == target.workspace_id)
                })
        })
    }

    pub(super) fn workspace_preview_action_blocked(&self) -> bool {
        self.navigate_workspace_id.as_ref().is_some_and(|target| {
            target.endpoint_id != self.active_endpoint_id || !self.navigation_target_valid(target)
        })
    }

    pub(super) fn move_navigate_workspace(&mut self, delta: isize) {
        let mobile = self.mobile_layout_active();
        let surface_available = self.snapshot.is_some() && self.pane_surface.is_some();
        let empty_collapsed_groups = HashSet::new();
        let mut targets = Vec::new();
        for endpoint in &self.endpoints {
            if endpoint.status != ClientEndpointStatus::Online {
                continue;
            }
            let Some(snapshot) = endpoint.snapshot.as_deref() else {
                continue;
            };
            let entries = if self.sidebar_collapsed && !mobile && surface_available {
                snapshot
                    .workspaces
                    .iter()
                    .enumerate()
                    .map(|(index, _)| WorkspaceEntry {
                        index,
                        indented: false,
                        last_child: false,
                    })
                    .collect()
            } else {
                let collapsed_groups = if mobile && surface_available {
                    &empty_collapsed_groups
                } else {
                    self.collapsed_groups_for_endpoint(&endpoint.endpoint_id)
                        .unwrap_or(&empty_collapsed_groups)
                };
                render::workspace_entries(snapshot, collapsed_groups)
            };
            for entry in entries {
                targets.push(WorkspaceNavigationTarget {
                    endpoint_id: endpoint.endpoint_id.clone(),
                    workspace_id: snapshot.workspaces[entry.index].workspace_id.clone(),
                    boot_id: snapshot.boot_id.clone(),
                    generation: endpoint.snapshot_generation,
                });
            }
        }
        if targets.is_empty() {
            return;
        }
        let current = self
            .navigate_workspace_id
            .as_ref()
            .and_then(|selected| targets.iter().position(|target| target == selected));
        let next = match current {
            Some(current) if mobile => {
                (current as isize + delta).clamp(0, targets.len() as isize - 1) as usize
            }
            Some(current) => (current as isize + delta).rem_euclid(targets.len() as isize) as usize,
            None if delta < 0 => targets.len() - 1,
            None => 0,
        };
        let target = targets.swap_remove(next);
        self.collapsed_endpoints.remove(&target.endpoint_id);
        if self.endpoints.len() == 1 && !mobile {
            self.reveal_workspace(&target.workspace_id);
        }
        self.navigate_workspace_id = Some(target);
        self.reveal_mobile_workspace = mobile;
        self.reveal_navigation_workspace =
            !mobile || self.snapshot.is_none() || self.pane_surface.is_none();
    }

    pub(super) fn accept_navigate_workspace(&mut self, outcome: &mut ClientShellInput) {
        let Some(target) = self.navigate_workspace_id.clone() else {
            self.mode = self.copy_or_terminal_mode();
            outcome.repaint = true;
            return;
        };
        if !self.navigation_target_valid(&target) {
            self.receive_endpoint_unavailable(
                "Workspace is no longer available; select a connected workspace".into(),
            );
            outcome.repaint = true;
            return;
        }
        let action_index = outcome.actions.len();
        if self.focus_or_activate(
            target.endpoint_id.clone(),
            ClientEndpointFocusTarget::Workspace(target.workspace_id.clone()),
            outcome,
        ) {
            // Endpoint handoffs already retain their coherent source frame in the runtime.
            // Only retain a highlight if a focus request was actually enqueued.
            if let Some(ClientShellAction::Endpoint { request, .. }) =
                outcome.actions.get(action_index)
            {
                self.pending_workspace_highlight = Some(PendingWorkspaceHighlight {
                    target,
                    request_id: request.id.clone(),
                    // A later focus can be coalesced with this one before a snapshot is sent.
                    expires_at: std::time::Instant::now() + std::time::Duration::from_secs(1),
                });
                self.reconcile_pending_workspace_highlight();
            }
            self.mode = ClientShellMode::Terminal;
            self.navigate_workspace_id = None;
        }
        outcome.repaint = true;
    }
}

/// The agent selected in navigate mode's agents section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NavigateAgentTarget {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) pane_id: String,
}

/// One displayed agent row, in sidebar order.
struct NavigateAgentRow {
    target: NavigateAgentTarget,
    height: u16,
    /// Rows from a stale machine are shown dimmed and cannot be focused.
    selectable: bool,
}

impl ClientShellState {
    /// The agent rows exactly as the expanded sidebar draws them, so keyboard
    /// order always matches the screen.
    fn navigate_agent_rows(&self) -> Vec<NavigateAgentRow> {
        let height = |rows: usize| rows.max(1).min(u16::MAX as usize) as u16;
        if self.multi_endpoint_active() {
            super::endpoint_agents::agent_rows(
                &self.endpoints,
                &self.active_endpoint_id,
                &self.config,
            )
            .into_iter()
            .map(|row| NavigateAgentRow {
                height: height(row.agent.rows.len()),
                selectable: !row.stale,
                target: NavigateAgentTarget {
                    endpoint_id: row.endpoint_id,
                    pane_id: row.agent.pane_id,
                },
            })
            .collect()
        } else {
            let Some(snapshot) = self.snapshot.as_deref() else {
                return Vec::new();
            };
            super::agent_sidebar::agent_rows(snapshot, &self.config, None)
                .into_iter()
                .map(|row| NavigateAgentRow {
                    height: height(row.rows.len()),
                    selectable: true,
                    target: NavigateAgentTarget {
                        endpoint_id: self.active_endpoint_id.clone(),
                        pane_id: row.pane_id,
                    },
                })
                .collect()
        }
    }

    /// Tab in navigate mode: switch between the workspace list and the agents
    /// list. Returns false when the agents list is not on screen (collapsed
    /// sidebar, mobile layout) or empty, so Tab keeps its pane-cycling role.
    pub(super) fn toggle_navigate_section(&mut self) -> bool {
        if self.navigate_agent.take().is_some() {
            self.reveal_navigation_workspace = true;
            return true;
        }
        if self.mobile_layout_active() || self.hits.agent_body.is_empty() {
            return false;
        }
        let rows = self.navigate_agent_rows();
        let focused = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_pane_id.as_deref());
        let start = rows
            .iter()
            .position(|row| {
                row.selectable
                    && row.target.endpoint_id == self.active_endpoint_id
                    && Some(row.target.pane_id.as_str()) == focused
            })
            .or_else(|| rows.iter().position(|row| row.selectable));
        let Some(start) = start else {
            return false;
        };
        self.select_navigate_agent(&rows, start);
        true
    }

    /// Move the agent selection, wrapping like the workspace list does.
    pub(super) fn move_navigate_agent(&mut self, delta: isize) {
        let rows = self.navigate_agent_rows();
        let selectable = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.selectable)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if selectable.is_empty() {
            return;
        }
        let current = self.navigate_agent.as_ref().and_then(|selected| {
            selectable
                .iter()
                .position(|index| &rows[*index].target == selected)
        });
        let next = match current {
            Some(current) => {
                (current as isize + delta).rem_euclid(selectable.len() as isize) as usize
            }
            None if delta < 0 => selectable.len() - 1,
            None => 0,
        };
        self.select_navigate_agent(&rows, selectable[next]);
    }

    fn select_navigate_agent(&mut self, rows: &[NavigateAgentRow], index: usize) {
        let heights = rows.iter().map(|row| row.height).collect::<Vec<_>>();
        let mut gaps = vec![self.config.agents.row_gap; rows.len()];
        if let Some(last) = gaps.last_mut() {
            *last = 0;
        }
        let body_height = self.hits.agent_body.height;
        if body_height > 0 {
            self.agent_scroll = super::scroll::list_scroll_start_to_reveal(
                &heights,
                &gaps,
                body_height,
                self.agent_scroll,
                index,
            );
        }
        self.navigate_agent = Some(rows[index].target.clone());
    }

    /// Enter on an agent focuses its pane (switching machine if needed) and
    /// leaves navigate mode, like clicking the agent row.
    pub(super) fn accept_navigate_agent(&mut self, outcome: &mut ClientShellInput) {
        let Some(target) = self.navigate_agent.clone() else {
            return;
        };
        let still_listed = self
            .navigate_agent_rows()
            .iter()
            .any(|row| row.selectable && row.target == target);
        if !still_listed {
            self.navigate_agent = None;
            self.receive_endpoint_unavailable("Agent is no longer available".into());
            outcome.repaint = true;
            return;
        }
        if self.focus_or_activate(
            target.endpoint_id,
            ClientEndpointFocusTarget::Pane(target.pane_id),
            outcome,
        ) {
            self.mode = ClientShellMode::Terminal;
            self.navigate_workspace_id = None;
            self.navigate_agent = None;
        }
        outcome.repaint = true;
    }
}
