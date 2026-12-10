def pad(value: object, width: int, fill: str = " ") -> str:
    s = str(value)
    return s if len(s) >= width else fill * (width - len(s)) + s
