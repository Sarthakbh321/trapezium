from fixture_pad import pad


def greet(name: str) -> str:
    return f"hello, {pad(name, 8)}"
