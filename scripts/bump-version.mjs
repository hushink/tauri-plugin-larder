#!/usr/bin/env node
import { readFileSync, writeFileSync } from 'node:fs'

const SEMVER = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/
const args = process.argv.slice(2)
const check = args[0] === '--check'
const version = check ? args[1] : args[0]

if (!version || !SEMVER.test(version)) {
  console.error('usage: node scripts/bump-version.mjs [--check] <semver>')
  process.exit(1)
}

const cargoPath = 'Cargo.toml'
const packagePath = 'package.json'
const cargo = readFileSync(cargoPath, 'utf8')
const pkg = JSON.parse(readFileSync(packagePath, 'utf8'))
const cargoVersion = cargo.match(/^version = "(.*)"$/m)?.[1]

if (!cargoVersion) {
  console.error('Cargo.toml has no package version')
  process.exit(1)
}

if (check) {
  const problems = []
  if (cargoVersion !== version) {
    problems.push(`Cargo.toml is ${cargoVersion}`)
  }
  if (pkg.version !== version) {
    problems.push(`package.json is ${pkg.version}`)
  }
  if (problems.length > 0) {
    console.error(`version mismatch for ${version}: ${problems.join(', ')}`)
    process.exit(1)
  }
  console.log(`Cargo.toml and package.json are ${version}`)
  process.exit(0)
}

writeFileSync(cargoPath, cargo.replace(/^version = ".*"$/m, `version = "${version}"`))
pkg.version = version
writeFileSync(packagePath, `${JSON.stringify(pkg, null, 2)}\n`)
console.log(`bumped Cargo.toml and package.json to ${version}`)
