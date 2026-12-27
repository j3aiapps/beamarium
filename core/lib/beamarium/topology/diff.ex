defmodule Beamarium.Topology.Diff do
  @moduledoc """
  What changed between two graphs of one subscription. A pid change under one vertex id is a
  restart. The agent keys a child without an id by its pid, so such a child never restarts
  in place: its old id is removed and its new one added.
  """

  @spec diff(map(), map()) :: map()
  def diff(%{vertices: old_vertices, edges: old_edges}, %{vertices: vertices, edges: edges}) do
    old = Map.new(old_vertices, &{&1.id, &1})
    new_ids = MapSet.new(vertices, & &1.id)

    {added, changed} = Enum.split_with(vertices, &(not Map.has_key?(old, &1.id)))
    changed = Enum.filter(changed, &(Map.fetch!(old, &1.id) != &1))

    restarted =
      for %{id: id, pid: pid} <- changed, restarted?(Map.fetch!(old, id).pid, pid), do: id

    old_edges = MapSet.new(old_edges)
    edges = MapSet.new(edges)

    %{
      added: added,
      changed: changed,
      removed: for(%{id: id} <- old_vertices, not MapSet.member?(new_ids, id), do: id),
      restarted: restarted,
      edges_added: Enum.sort(MapSet.difference(edges, old_edges)),
      edges_removed: Enum.sort(MapSet.difference(old_edges, edges))
    }
  end

  defp restarted?(was, now), do: was != nil and now != nil and was != now
end
