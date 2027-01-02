from sw2sc import redundant


def test_duplicate_dimensions_follow_the_first_driver():
    sk = {
        "points": [{"pos": [0, 0], "fixed": True}, {"pos": [10, 0], "fixed": False},
                   {"pos": [10, 5], "fixed": False}],
        "curves": [{"type": "line", "a": 0, "b": 1}, {"type": "line", "a": 1, "b": 2}],
        "constraints": [
            {"type": "distance", "p": 0, "q": 1, "param": "S_D1", "value": 10},
            {"type": "distance", "p": 1, "q": 0, "param": "S_D2", "value": 10},
            {"type": "distance", "p": 1, "q": 2, "param": "S_D3", "value": 5},
        ],
    }
    params = [{"name": f"S_D{i}", "expr": str(v)} for i, v in enumerate((10, 10, 5), 1)]
    redundant.mark([{"type": "sketch", "sketch": sk}], params)
    assert [c.get("driven", False) for c in sk["constraints"]] == [False, True, False]
    assert params[1]["expr"] == "S_D1"
