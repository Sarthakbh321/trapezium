# trapezium

An open-source, embeddable sandbox for AI agents: a virtual filesystem (in-memory by default), a
built-in shell, and Python + JavaScript/TypeScript execution with real packages (numpy, pandas, npm
libraries). It's a library you import from Python or Node, not infrastructure you run: no containers,
VMs, paid services or system setup.

```python
from trapezium import Sandbox

with Sandbox() as sb:
    sb.shell("pip install pandas && npm install zod")
    sb.run_python("import pandas as pd; print(pd.__version__)")
    sb.run_js("import { z } from 'zod'; console.log(z.string().parse('ok'))")
```

```ts
import { Sandbox } from "trapezium";

await using sb = await Sandbox.create();
await sb.fs.write("/workspace/data.csv", "a,b\n1,2\n");
const out = await sb.shell("python -c 'import pandas as pd; print(pd.read_csv(\"data.csv\"))'");
```

> **Status:** design phase. Nothing above is implemented yet. The design lives in the developer
> docs (`apps/docs-dev/content/docs`). Start at `index.mdx` and `roadmap.mdx`.
