import { randomUUID } from 'node:crypto'
import process from 'node:process'
import { beaconRelayFixture, executeBeaconSql } from './beacon-relay-fixture'

export interface BeaconSchema {
  fixture: Awaited<ReturnType<typeof beaconRelayFixture>>
  databaseUrl: string
  schema: string
}

export async function withBeaconSchema(port: number, prefix: 'usercontent' | 'capacity', use: (context: BeaconSchema) => Promise<void>) {
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `${prefix}_${randomUUID().replaceAll('-', '')}`
  const isolated = new URL(database)
  isolated.searchParams.set('options', `-c search_path=${schema}`)

  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  try {
    const fixture = await beaconRelayFixture(port)
    try {
      await use({ fixture, databaseUrl: isolated.toString(), schema })
    }
    finally {
      await fixture.close()
    }
  }
  finally {
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }
}

export async function withUserContentBeacon(
  options: {
    port: number
    origin?: string
    installationSubdomains?: boolean
    timeoutMs?: number
  },
  use: (origins: { url: string, usercontent: string }) => Promise<void>,
) {
  await withBeaconSchema(options.port, 'usercontent', async ({ fixture, databaseUrl }) => {
    const usercontent = `http://127.0.0.1:${options.port}`
    const env: NodeJS.ProcessEnv = {
      CAIRN_BEACON_ORIGIN: options.origin ?? fixture.url,
      CAIRN_BEACON_USERCONTENT_ORIGIN: usercontent,
    }
    if (options.installationSubdomains)
      env.CAIRN_BEACON_INSTALLATION_SUBDOMAINS = 'true'

    const beacon = fixture.beacon(databaseUrl, env)
    await fixture.waitForBeacon(beacon, options.timeoutMs)
    await use({ url: fixture.url, usercontent })
  })
}
