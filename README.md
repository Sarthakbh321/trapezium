# trapezium

An open-source sandbox for AI agents: an in-memory filesystem, a shell, and Python + JavaScript/TypeScript
execution with real packages (numpy, pandas, npm libraries). It runs inside your app, and you use it
from Python or Node. You don't need a VM, a container daemon, a paid service or any system setup.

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
