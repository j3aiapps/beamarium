defmodule PhxAppWeb.HelloLive do
  use PhxAppWeb, :live_view

  def render(assigns) do
    ~H"""
    <p id="greeting">{greeting()}</p>
    """
  end

  def greeting, do: "Hello v1"
end
