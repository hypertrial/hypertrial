import {defineConfig} from "@playwright/test"
export default defineConfig({testMatch: /browser\.pw\.ts/,workers:1,timeout:12000})
