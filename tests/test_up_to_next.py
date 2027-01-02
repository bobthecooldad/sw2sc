"""A cut that ends at a face (the next one, or a surface that isn't found), where that is round:
no length to a level face fits."""
import copy

import pytest

from sw2sc import features, verify


def _bar_with_a_side_hole(end_type):
    """A round bar and a hole from its middle out through its curved wall."""
    outline = features.Sketch("Sketch1", 0, points={1: (0., 0.)}, circles=[(1, 0.02)])
    outline.add_plane((features.FRONT, (0., 0., 0.)), "test")
    hole = features.Sketch("Sketch2", 2, points={1: (0., 0.015)}, circles=[(1, 0.004)])
    hole.add_plane((((1., 0., 0.), (0., 0., 1.), (0., -1., 0.)), (0., 0., 0.)), "test")
    cut = features.Feature("cut", "Cut-Extrude1", 3, "moICE_c", profile="Sketch2", end_type=end_type)
    cut.through_all = end_type is None
    return [features.Feature("sketch", "Sketch1", 0, "moProfileFeature_c", sketch=outline),
            features.Feature("boss", "Boss-Extrude1", 1, "moExtrusion_c", depth_mm=40.0, profile="Sketch1"),
            features.Feature("sketch", "Sketch2", 2, "moProfileFeature_c", sketch=hole), cut]


def test_an_end_is_looked_for_on_the_body_before_the_feature():
    feats = _bar_with_a_side_hole(None)     # through all: its own way needs no end
    slot = copy.deepcopy(feats[2:])
    slot[0].name = slot[0].sketch.name = slot[1].profile = "Sketch3"
    slot[1].name = "Cut-Extrude2"
    feats += slot
    boss, cut, later = feats[1], feats[3], feats[5]
    made = {f.name: ("positive", "cut") for f in (cut, later)}
    names = lambda i, order: [f["name"] for f in verify._design_before(i, order, "t", feats, made, None, True, {})["features"]]  # noqa: E731
    assert names(1, [boss, cut, later]) == ["Sketch1", "Boss-Extrude1", "Sketch2"]
    # one built out of turn has to be in the body
    assert "Cut-Extrude2" in names(2, [boss, later, cut])


@pytest.mark.parametrize("side, end_type", [("positive", 2), ("negative", 2), ("positive", 4)])
def test_a_cut_up_to_a_round_wall_is_rebuilt(side, end_type):
    cli = verify.find_cli()
    if not cli:
        pytest.skip("solidcraft-cli not found")
    saved = features.design("t", _bar_with_a_side_hole(None), {"Cut-Extrude1": (side, "cut")}, None, True, {})
    built = verify.rebuild(copy.deepcopy(_bar_with_a_side_hole(end_type)), saved, "t", cli)
    assert built is not None
    extent = built["features"][-1]["extent"]
    assert extent["direction"] == side
    # up to next stays up to next; a lost surface end is reached by going through all
    assert extent["to_next" if end_type == 2 else "through_all"] is True
