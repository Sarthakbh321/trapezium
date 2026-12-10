import { llmsHandlers } from "@/lib/source";
import type { Route } from "./+types/llms-page";

export const loader = ({ params }: Route.LoaderArgs) =>
  llmsHandlers.page(params["*"].split("/").filter((s) => s.length > 0));
